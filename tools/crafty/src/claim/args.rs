//! `--flag` parsing for `crafty claim`, following `claim_check.py`'s `argparse` contract.
//!
//! Same option names, defaults and required set as the Python tool; the program name in the usage /
//! help text is `crafty claim` instead of `claim_check.py` (documented in `claim::mod`). The Python
//! tool's "`--prs` and `--pr` are required" message is printed by hand, not by argparse, and keeps
//! its exact wording.

use crate::argparse::{
    ambiguous_message, expected_one_argument, ignored_explicit_argument, invalid_int, is_value,
    parse_python_int, resolve, split_long, unrecognized, ParseError, Resolution,
};

#[derive(Debug, Clone, Default)]
pub(crate) struct Args {
    pub prs: Option<String>,
    pub pr: Option<i64>,
    pub self_test: bool,
}

#[derive(Debug)]
pub(crate) enum Parsed {
    Help(String),
    Run(Args),
}

const MAIN_USAGE: &str = "usage: crafty claim [-h] [--prs PRS] [--pr PR] [--self-test]\n";

const MAIN_HELP: &str = "\
usage: crafty claim [-h] [--prs PRS] [--pr PR] [--self-test]

Read-only duplicate-claim check for one PR.

options:
  -h, --help   show this help message and exit
  --prs PRS    JSON file with the host's open-PR list ('-' reads stdin)
  --pr PR      the PR being checked
  --self-test  run the built-in fixtures
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flag {
    Help,
    Prs,
    Pr,
    SelfTest,
}

const FLAGS: [(&str, Flag); 4] = [
    ("--help", Flag::Help),
    ("--prs", Flag::Prs),
    ("--pr", Flag::Pr),
    ("--self-test", Flag::SelfTest),
];

fn error(message: String) -> ParseError {
    ParseError {
        usage: MAIN_USAGE,
        program: "crafty claim".to_string(),
        message,
    }
}

/// Consume the value of an option, accepting `--flag=value` and a following value token.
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
            // argparse keeps the `--` itself in the unrecognized list (verified against Python 3.12).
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
        let (option, canonical) = match resolve(&FLAGS, name) {
            Resolution::Known(option, canonical) => (option, canonical),
            Resolution::Unknown => {
                extras.push(token.clone());
                continue;
            }
            Resolution::Ambiguous => {
                return Err(error(ambiguous_message(name, &FLAGS)));
            }
        };
        match option {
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
            Flag::Prs => {
                args.prs = Some(take_value(canonical, inline, arguments, &mut index)?);
            }
            Flag::Pr => {
                let value = take_value(canonical, inline, arguments, &mut index)?;
                match parse_python_int(&value) {
                    Some(number) => args.pr = Some(number),
                    None => return Err(error(invalid_int(canonical, &value))),
                }
            }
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

    fn args(arguments: &[&str]) -> Vec<String> {
        arguments
            .iter()
            .map(|argument| (*argument).to_string())
            .collect()
    }

    fn parse(arguments: &[&str]) -> Result<Parsed, String> {
        parse_args(&args(arguments)).map_err(|error| error.stderr())
    }

    #[test]
    fn parses_claim_options() {
        let Parsed::Run(parsed) = parse(&["--prs", "prs.json", "--pr", "42"]).expect("parses")
        else {
            panic!("expected run");
        };
        assert_eq!(parsed.prs.as_deref(), Some("prs.json"));
        assert_eq!(parsed.pr, Some(42));
        assert!(!parsed.self_test);
        let Parsed::Run(parsed) = parse(&["--prs=-", "--pr=7"]).expect("parses") else {
            panic!("expected run");
        };
        assert_eq!(parsed.prs.as_deref(), Some("-"));
        assert_eq!(parsed.pr, Some(7));
        let Parsed::Run(parsed) = parse(&["--self-test"]).expect("parses") else {
            panic!("expected run");
        };
        assert!(parsed.self_test);
        // Abbreviations and repeated options follow argparse (last value wins).
        let Parsed::Run(parsed) =
            parse(&["--prs", "a", "--prs", "b", "--pr", "-3"]).expect("parses")
        else {
            panic!("expected run");
        };
        assert_eq!(parsed.prs.as_deref(), Some("b"));
        assert_eq!(parsed.pr, Some(-3));
    }

    #[test]
    fn usage_errors_match_argparse() {
        let failure = parse(&["--pr", "x"]).expect_err("invalid int");
        assert!(failure.ends_with("crafty claim: error: argument --pr: invalid int value: 'x'\n"));
        let failure = parse(&["--prs"]).expect_err("missing value");
        assert!(failure.ends_with("crafty claim: error: argument --prs: expected one argument\n"));
        let failure = parse(&["--bad"]).expect_err("unknown");
        assert!(failure.ends_with("crafty claim: error: unrecognized arguments: --bad\n"));
        let failure = parse(&["--", "--prs", "x"]).expect_err("dash-dash");
        assert!(failure.ends_with("crafty claim: error: unrecognized arguments: -- --prs x\n"));
        let failure = parse(&["--self-test=x"]).expect_err("explicit argument");
        assert!(failure.ends_with(
            "crafty claim: error: argument --self-test: ignored explicit argument 'x'\n"
        ));
        let failure = parse(&["--prs=a", "--prs=b", "--pr=1", "--p"]).expect_err("ambiguous");
        assert!(failure
            .ends_with("crafty claim: error: ambiguous option: --p could match --prs, --pr\n"));
    }

    #[test]
    fn help_is_printed_for_h() {
        let Parsed::Help(text) = parse(&["-h"]).expect("help") else {
            panic!("expected help");
        };
        assert!(text.starts_with("usage: crafty claim"));
        assert!(text.contains("--self-test"));
    }
}
