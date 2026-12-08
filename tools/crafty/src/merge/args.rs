//! `--flag` parsing for `crafty merge`, following `auto_merge.py`'s `argparse` contract.
//!
//! Same option names, defaults, `--flag=value` form, long-option abbreviation, negative-number
//! values and error wording. The one documented divergence is the program name in the usage block:
//! argparse prints `auto_merge.py`, the port prints `crafty merge` (the differential harness
//! compares the final `: error:` line after that substitution, exactly like `crafty workflow`).
//!
//! The manual post-parse checks from the Python `main()` (`--merge`/`--enqueue` exclusivity,
//! `--check`/`--precheck` decide-only, `--pr` required) are in `merge::execute` because they use
//! `parser.error`'s usage block but run after parsing in the Python tool.

use crate::pyjson::py_str_repr;

use super::rules::python_int;

pub(crate) const MAIN_USAGE: &str = "\
usage: crafty merge [-h] [--pr PR] [--check] [--merge] [--enqueue]
                    [--host {github,gitea}] [--server SERVER] [--root ROOT]
                    [--json] [--precheck] [--self-test]
";

pub(crate) const MAIN_HELP: &str = "\
usage: crafty merge [-h] [--pr PR] [--check] [--merge] [--enqueue]
                    [--host {github,gitea}] [--server SERVER] [--root ROOT]
                    [--json] [--precheck] [--self-test]

Risk-tiered merge commit for a solo owner.

options:
  -h, --help            show this help message and exit
  --pr PR
  --check               decide only (default)
  --merge               merge when eligible
  --enqueue             Gitea 29+: add to the merge queue when eligible (the
                        queue merges)
  --host {github,gitea}
  --server SERVER       Gitea base URL
  --root ROOT
  --json
  --precheck            decide without the state label; a later --merge re-
                        checks the label
  --self-test
";

#[derive(Debug, Clone)]
pub(crate) struct Args {
    pub pr: Option<i64>,
    pub check: bool,
    pub merge: bool,
    pub enqueue: bool,
    pub host: Option<String>,
    pub server: Option<String>,
    pub root: String,
    pub json: bool,
    pub precheck: bool,
    pub self_test: bool,
}

pub(crate) enum Parsed {
    Help(String),
    Run(Args),
}

/// A usage error: argparse prints the usage block and `<prog>: error: <message>` (exit 2).
#[derive(Debug)]
pub(crate) struct ParseError {
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OptionId {
    Help,
    Pr,
    Check,
    Merge,
    Enqueue,
    Host,
    Server,
    Root,
    Json,
    Precheck,
    SelfTest,
}

const OPTIONS: [(&str, OptionId); 11] = [
    ("--help", OptionId::Help),
    ("--pr", OptionId::Pr),
    ("--check", OptionId::Check),
    ("--merge", OptionId::Merge),
    ("--enqueue", OptionId::Enqueue),
    ("--host", OptionId::Host),
    ("--server", OptionId::Server),
    ("--root", OptionId::Root),
    ("--json", OptionId::Json),
    ("--precheck", OptionId::Precheck),
    ("--self-test", OptionId::SelfTest),
];

enum Resolution {
    Known(OptionId, &'static str),
    Unknown,
    Ambiguous(Vec<&'static str>),
}

/// argparse long-option resolution: exact match first, then unambiguous prefix.
fn resolve(name: &str) -> Resolution {
    let long = format!("--{name}");
    if let Some((canonical, id)) = OPTIONS.iter().find(|(option, _)| *option == long) {
        return Resolution::Known(*id, canonical);
    }
    let matches: Vec<&'static str> = OPTIONS
        .iter()
        .filter(|(option, _)| option.starts_with(&long))
        .map(|(option, _)| *option)
        .collect();
    match matches.len() {
        0 => Resolution::Unknown,
        1 => {
            let canonical = matches[0];
            let id = OPTIONS
                .iter()
                .find(|(option, _)| *option == canonical)
                .map(|(_, id)| *id)
                .expect("matched option exists");
            Resolution::Known(id, canonical)
        }
        _ => Resolution::Ambiguous(matches),
    }
}

/// Split `name=value` inside a long option token (argparse accepts `--flag=value`).
fn split_long(token: &str) -> (&str, Option<&str>) {
    let without = &token[2..];
    match without.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (without, None),
    }
}

/// argparse accepts a token starting with `-` as an option value when it looks like a negative
/// number (`-1`, `-1.5`, ...); anything else starting with `-` is parsed as an option.
fn is_value(argument: &str) -> bool {
    if argument == "-" || !argument.starts_with('-') {
        return true;
    }
    let Some(rest) = argument.strip_prefix('-') else {
        return false;
    };
    if !rest.is_empty() && rest.chars().all(|character| character.is_ascii_digit()) {
        return true;
    }
    match rest.split_once('.') {
        Some((whole, fraction)) => {
            whole.chars().all(|character| character.is_ascii_digit())
                && !fraction.is_empty()
                && fraction.chars().all(|character| character.is_ascii_digit())
        }
        None => false,
    }
}

fn ignored_explicit_argument(canonical: &str, value: &str) -> ParseError {
    ParseError {
        message: format!(
            "argument {canonical}: ignored explicit argument {}",
            py_str_repr(value)
        ),
    }
}

fn take_value(
    canonical: &str,
    inline: Option<&str>,
    arguments: &[String],
    index: &mut usize,
) -> Result<String, ParseError> {
    if let Some(value) = inline {
        return Ok(value.to_string());
    }
    let Some(candidate) = arguments.get(*index) else {
        return Err(ParseError {
            message: format!("argument {canonical}: expected one argument"),
        });
    };
    if !is_value(candidate) {
        return Err(ParseError {
            message: format!("argument {canonical}: expected one argument"),
        });
    }
    *index += 1;
    Ok(candidate.clone())
}

pub(crate) fn parse_args(arguments: &[String]) -> Result<Parsed, ParseError> {
    let mut args = Args {
        pr: None,
        check: false,
        merge: false,
        enqueue: false,
        host: None,
        server: None,
        root: ".".to_string(),
        json: false,
        precheck: false,
        self_test: false,
    };
    let mut extras: Vec<String> = Vec::new();
    let mut index = 0;
    while index < arguments.len() {
        let token = &arguments[index];
        index += 1;
        if token == "-h" || token == "--help" {
            return Ok(Parsed::Help(MAIN_HELP.to_string()));
        }
        if token == "--" {
            // argparse keeps the `--` itself in the unrecognized list.
            extras.push(token.clone());
            extras.extend(arguments[index..].iter().cloned());
            break;
        }
        if !token.starts_with("--") {
            extras.push(token.clone());
            continue;
        }
        let (name, inline) = split_long(token);
        let (option, canonical) = match resolve(name) {
            Resolution::Known(option, canonical) => (option, canonical),
            Resolution::Unknown => {
                extras.push(token.clone());
                continue;
            }
            Resolution::Ambiguous(matches) => {
                return Err(ParseError {
                    message: format!(
                        "ambiguous option: --{name} could match {}",
                        matches.join(", ")
                    ),
                });
            }
        };
        match option {
            OptionId::Help => {
                if let Some(value) = inline {
                    return Err(ignored_explicit_argument("-h/--help", value));
                }
                return Ok(Parsed::Help(MAIN_HELP.to_string()));
            }
            OptionId::Check
            | OptionId::Merge
            | OptionId::Enqueue
            | OptionId::Json
            | OptionId::Precheck
            | OptionId::SelfTest => {
                if let Some(value) = inline {
                    return Err(ignored_explicit_argument(canonical, value));
                }
                match option {
                    OptionId::Check => args.check = true,
                    OptionId::Merge => args.merge = true,
                    OptionId::Enqueue => args.enqueue = true,
                    OptionId::Json => args.json = true,
                    OptionId::Precheck => args.precheck = true,
                    _ => args.self_test = true,
                }
            }
            OptionId::Pr => {
                let value = take_value(canonical, inline, arguments, &mut index)?;
                let Some(parsed) = python_int(&value) else {
                    return Err(ParseError {
                        message: format!(
                            "argument --pr: invalid int value: {}",
                            py_str_repr(&value)
                        ),
                    });
                };
                args.pr = Some(parsed);
            }
            OptionId::Host => {
                let value = take_value(canonical, inline, arguments, &mut index)?;
                if value != "github" && value != "gitea" {
                    return Err(ParseError {
                        message: format!(
                            "argument --host: invalid choice: {} (choose from 'github', 'gitea')",
                            py_str_repr(&value)
                        ),
                    });
                }
                args.host = Some(value);
            }
            OptionId::Server => {
                args.server = Some(take_value(canonical, inline, arguments, &mut index)?);
            }
            OptionId::Root => {
                args.root = take_value(canonical, inline, arguments, &mut index)?;
            }
        }
    }
    if !extras.is_empty() {
        return Err(ParseError {
            message: format!("unrecognized arguments: {}", extras.join(" ")),
        });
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

    fn run(arguments: &[&str]) -> Args {
        match parse_args(&args(arguments)) {
            Ok(Parsed::Run(parsed)) => parsed,
            Ok(Parsed::Help(_)) => panic!("expected Run for {arguments:?}"),
            Err(error) => panic!("expected Run for {arguments:?}, got error {error:?}"),
        }
    }

    fn error(arguments: &[&str]) -> String {
        match parse_args(&args(arguments)) {
            Err(error) => error.message,
            Ok(_) => panic!("must be rejected: {arguments:?}"),
        }
    }

    #[test]
    fn defaults_match_python() {
        let parsed = run(&["--pr", "12"]);
        assert_eq!(parsed.pr, Some(12));
        assert!(!parsed.check && !parsed.merge && !parsed.enqueue && !parsed.json);
        assert!(!parsed.precheck && !parsed.self_test);
        assert_eq!(parsed.host, None);
        assert_eq!(parsed.server, None);
        assert_eq!(parsed.root, ".");
        assert!(run(&["--pr", "12", "--merge"]).merge);
        assert!(run(&["--pr=12", "--json"]).json);
    }

    #[test]
    fn abbreviation_and_values_match_argparse() {
        assert_eq!(run(&["--pr=7", "--r", "x"]).root, "x");
        assert!(run(&["--check", "--pre"]).precheck);
        assert_eq!(run(&["--pr", "-3"]).pr, Some(-3));
        assert_eq!(run(&["--pr", " 3 "]).pr, Some(3));
        assert_eq!(run(&["--pr", "1_0"]).pr, Some(10));
        assert_eq!(
            error(&["--pr", "x"]),
            "argument --pr: invalid int value: 'x'"
        );
        assert_eq!(error(&["--pr"]), "argument --pr: expected one argument");
        assert_eq!(
            error(&["--host", "bitbucket", "--pr", "1"]),
            "argument --host: invalid choice: 'bitbucket' (choose from 'github', 'gitea')"
        );
        assert_eq!(
            error(&["--p"]),
            "ambiguous option: --p could match --pr, --precheck"
        );
        assert_eq!(error(&["--bogus"]), "unrecognized arguments: --bogus");
        assert_eq!(error(&["extra"]), "unrecognized arguments: extra");
        assert_eq!(
            error(&["--pr", "1", "--merge=true"]),
            "argument --merge: ignored explicit argument 'true'"
        );
        assert_eq!(
            error(&["--pr", "1", "--", "x"]),
            "unrecognized arguments: -- x"
        );
    }

    #[test]
    fn help_is_immediate() {
        assert!(matches!(
            parse_args(&args(&["--pr", "1", "--help"])),
            Ok(Parsed::Help(text)) if text.starts_with("usage: crafty merge")
        ));
        assert!(matches!(parse_args(&args(&["-h"])), Ok(Parsed::Help(_))));
    }
}
