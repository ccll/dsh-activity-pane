//! `--flag` parsing for `crafty workflow`, following the Python tool's `argparse` contract.
//!
//! Same option names, defaults, required set, subcommand table, long-option abbreviation,
//! `--flag=value` form and error wording. The Python program name (`workflow_check.py`) is replaced
//! by `crafty workflow`; that is the only expected difference in usage/help output (documented in
//! `workflow::mod`), so the differential harness compares the `: error:` line after normalizing it.

use crate::pyjson::py_str_repr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Issue,
    Pr,
    Release,
    Repo,
}

impl Command {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "issue" => Some(Command::Issue),
            "pr" => Some(Command::Pr),
            "release" => Some(Command::Release),
            "repo" => Some(Command::Repo),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Command::Issue => "issue",
            Command::Pr => "pr",
            Command::Release => "release",
            Command::Repo => "repo",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Args {
    pub root: String,
    pub json: bool,
    pub self_test: bool,
    pub command: Option<Command>,
    pub repo: Option<String>,
    pub number: Option<i64>,
    pub online: bool,
    pub advance: bool,
    pub apply: bool,
}

pub(crate) enum Parsed {
    Help(String),
    Run(Args),
}

/// A usage error: argparse prints the usage block and `prog: error: <message>` (exit 2).
#[derive(Debug)]
pub(crate) struct ParseError {
    pub usage: &'static str,
    pub program: String,
    pub message: String,
}

pub(crate) const MAIN_USAGE: &str = "\
usage: crafty workflow [-h] [--root ROOT] [--json] [--self-test]
                       {issue,pr,release,repo} ...
";

const ISSUE_USAGE: &str = "\
usage: crafty workflow issue [-h] --repo REPO --number NUMBER [--online]
";

const PR_USAGE: &str = "\
usage: crafty workflow pr [-h] --repo REPO --number NUMBER [--online]
                          [--advance] [--apply]
";

const RELEASE_USAGE: &str = "\
usage: crafty workflow release [-h] --repo REPO --number NUMBER [--online]
";

const REPO_USAGE: &str = "usage: crafty workflow repo [-h]\n";

pub(crate) const MAIN_HELP: &str = "\
usage: crafty workflow [-h] [--root ROOT] [--json] [--self-test]
                       {issue,pr,release,repo} ...

crafty 2.0 workflow checker

positional arguments:
  {issue,pr,release,repo}

options:
  -h, --help            show this help message and exit
  --root ROOT           repository root
  --json
  --self-test
";

fn sub_usage(command: Command) -> &'static str {
    match command {
        Command::Issue => ISSUE_USAGE,
        Command::Pr => PR_USAGE,
        Command::Release => RELEASE_USAGE,
        Command::Repo => REPO_USAGE,
    }
}

pub(crate) fn sub_help(command: Command) -> String {
    let mut text = String::from(sub_usage(command));
    text.push_str("\noptions:\n  -h, --help       show this help message and exit\n");
    match command {
        Command::Issue | Command::Release => {
            text.push_str("  --repo REPO\n  --number NUMBER\n  --online\n");
        }
        Command::Pr => {
            text.push_str("  --repo REPO\n  --number NUMBER\n  --online\n  --advance\n  --apply\n");
        }
        Command::Repo => {}
    }
    text
}

fn main_error(message: String) -> ParseError {
    ParseError {
        usage: MAIN_USAGE,
        program: "crafty workflow".to_string(),
        message,
    }
}

fn sub_error(command: Command, message: String) -> ParseError {
    ParseError {
        usage: sub_usage(command),
        program: format!("crafty workflow {}", command.as_str()),
        message,
    }
}

fn command_choices() -> String {
    ["issue", "pr", "release", "repo"]
        .iter()
        .map(|choice| py_str_repr(choice))
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MainOption {
    Help,
    Root,
    Json,
    SelfTest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubOption {
    Help,
    Repo,
    Number,
    Online,
    Advance,
    Apply,
}

const MAIN_OPTIONS: [(&str, MainOption); 4] = [
    ("--help", MainOption::Help),
    ("--root", MainOption::Root),
    ("--json", MainOption::Json),
    ("--self-test", MainOption::SelfTest),
];

const REPO_OPTIONS: [(&str, SubOption); 1] = [("--help", SubOption::Help)];

const SUB_OPTIONS: [(&str, SubOption); 4] = [
    ("--help", SubOption::Help),
    ("--repo", SubOption::Repo),
    ("--number", SubOption::Number),
    ("--online", SubOption::Online),
];

const PR_OPTIONS: [(&str, SubOption); 6] = [
    ("--help", SubOption::Help),
    ("--repo", SubOption::Repo),
    ("--number", SubOption::Number),
    ("--online", SubOption::Online),
    ("--advance", SubOption::Advance),
    ("--apply", SubOption::Apply),
];

fn sub_options(command: Command) -> &'static [(&'static str, SubOption)] {
    match command {
        Command::Pr => &PR_OPTIONS,
        Command::Repo => &REPO_OPTIONS,
        Command::Issue | Command::Release => &SUB_OPTIONS,
    }
}

enum Resolution<T: Copy> {
    Known(T, &'static str),
    Unknown,
    Ambiguous(Vec<&'static str>),
}

/// argparse long-option resolution: exact match first, then unambiguous prefix.
fn resolve<T: Copy>(options: &[(&'static str, T)], name: &str) -> Resolution<T> {
    let long = format!("--{name}");
    if let Some((canonical, id)) = options.iter().find(|(option, _)| *option == long) {
        return Resolution::Known(*id, canonical);
    }
    let matches: Vec<&'static str> = options
        .iter()
        .filter(|(option, _)| option.starts_with(&long))
        .map(|(option, _)| *option)
        .collect();
    match matches.len() {
        0 => Resolution::Unknown,
        1 => {
            let canonical = matches[0];
            let id = options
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

/// Python `int(value)` for the `--number` type: surrounding whitespace, optional sign, digits with
/// single underscores between them. Values outside `i64` are rejected (Python's `int` is
/// arbitrary-precision; real issue numbers fit — documented in `workflow::mod`).
fn parse_python_int(value: &str) -> Option<i64> {
    let trimmed = crate::pyjson::python_strip(value);
    let (sign, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1i64, rest),
        None => (1, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    if digits.is_empty() {
        return None;
    }
    let mut clean = String::with_capacity(digits.len());
    let mut after_underscore = true;
    for character in digits.chars() {
        if character == '_' {
            if after_underscore {
                return None;
            }
            after_underscore = true;
        } else if character.is_ascii_digit() {
            clean.push(character);
            after_underscore = false;
        } else {
            return None;
        }
    }
    if after_underscore {
        return None;
    }
    clean.parse::<i64>().ok().map(|number| sign * number)
}

fn ignored_explicit_argument(canonical: &str, value: &str) -> String {
    format!(
        "argument {canonical}: ignored explicit argument {}",
        py_str_repr(value)
    )
}

pub(crate) fn parse_args(arguments: &[String]) -> Result<Parsed, ParseError> {
    let mut root = ".".to_string();
    let mut json = false;
    let mut self_test = false;
    let mut command: Option<Command> = None;
    let mut repo: Option<String> = None;
    let mut number: Option<i64> = None;
    let mut online = false;
    let mut advance = false;
    let mut apply = false;
    let mut extras: Vec<String> = Vec::new();
    let mut index = 0;
    while index < arguments.len() {
        let token = &arguments[index];
        index += 1;
        if token == "-h" || token == "--help" || token == "-help" {
            return Ok(match command {
                Some(command) => Parsed::Help(sub_help(command)),
                None => Parsed::Help(MAIN_HELP.to_string()),
            });
        }
        match command {
            None => {
                if token == "--" {
                    return Err(main_error(format!(
                        "argument command: invalid choice: {} (choose from {})",
                        py_str_repr(token),
                        command_choices()
                    )));
                }
                if !token.starts_with("--") {
                    if token.starts_with('-') {
                        extras.push(token.clone());
                        continue;
                    }
                    match Command::parse(token) {
                        Some(parsed) => command = Some(parsed),
                        None => {
                            return Err(main_error(format!(
                                "argument command: invalid choice: {} (choose from {})",
                                py_str_repr(token),
                                command_choices()
                            )));
                        }
                    }
                    continue;
                }
                let (name, inline) = split_long(token);
                let (option, canonical) = match resolve(&MAIN_OPTIONS, name) {
                    Resolution::Known(option, canonical) => (option, canonical),
                    Resolution::Unknown => {
                        extras.push(token.clone());
                        continue;
                    }
                    Resolution::Ambiguous(matches) => {
                        return Err(main_error(format!(
                            "ambiguous option: --{name} could match {}",
                            matches.join(", ")
                        )));
                    }
                };
                match option {
                    MainOption::Help => {
                        if let Some(value) = inline {
                            return Err(main_error(ignored_explicit_argument(canonical, value)));
                        }
                        return Ok(Parsed::Help(MAIN_HELP.to_string()));
                    }
                    MainOption::Json | MainOption::SelfTest => {
                        if let Some(value) = inline {
                            return Err(main_error(ignored_explicit_argument(canonical, value)));
                        }
                        if option == MainOption::Json {
                            json = true;
                        } else {
                            self_test = true;
                        }
                    }
                    MainOption::Root => {
                        let value = match inline {
                            Some(value) => value.to_string(),
                            None => {
                                let Some(candidate) = arguments.get(index) else {
                                    return Err(main_error(format!(
                                        "argument {canonical}: expected one argument"
                                    )));
                                };
                                if !is_value(candidate) {
                                    return Err(main_error(format!(
                                        "argument {canonical}: expected one argument"
                                    )));
                                }
                                index += 1;
                                candidate.clone()
                            }
                        };
                        root = value;
                    }
                }
            }
            Some(selected) => {
                if token == "--" {
                    // argparse keeps the `--` itself in the unrecognized list.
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
                let (option, canonical) = match resolve(sub_options(selected), name) {
                    Resolution::Known(option, canonical) => (option, canonical),
                    Resolution::Unknown => {
                        extras.push(token.clone());
                        continue;
                    }
                    Resolution::Ambiguous(matches) => {
                        return Err(sub_error(
                            selected,
                            format!(
                                "ambiguous option: --{name} could match {}",
                                matches.join(", ")
                            ),
                        ));
                    }
                };
                match option {
                    SubOption::Help => {
                        if let Some(value) = inline {
                            return Err(sub_error(
                                selected,
                                ignored_explicit_argument(canonical, value),
                            ));
                        }
                        return Ok(Parsed::Help(sub_help(selected)));
                    }
                    SubOption::Online | SubOption::Advance | SubOption::Apply => {
                        if let Some(value) = inline {
                            return Err(sub_error(
                                selected,
                                ignored_explicit_argument(canonical, value),
                            ));
                        }
                        match option {
                            SubOption::Online => online = true,
                            SubOption::Advance => advance = true,
                            _ => apply = true,
                        }
                    }
                    SubOption::Repo => {
                        let value = match inline {
                            Some(value) => value.to_string(),
                            None => {
                                let Some(candidate) = arguments.get(index) else {
                                    return Err(sub_error(
                                        selected,
                                        format!("argument {canonical}: expected one argument"),
                                    ));
                                };
                                if !is_value(candidate) {
                                    return Err(sub_error(
                                        selected,
                                        format!("argument {canonical}: expected one argument"),
                                    ));
                                }
                                index += 1;
                                candidate.clone()
                            }
                        };
                        repo = Some(value);
                    }
                    SubOption::Number => {
                        let value = match inline {
                            Some(value) => value.to_string(),
                            None => {
                                let Some(candidate) = arguments.get(index) else {
                                    return Err(sub_error(
                                        selected,
                                        format!("argument {canonical}: expected one argument"),
                                    ));
                                };
                                if !is_value(candidate) {
                                    return Err(sub_error(
                                        selected,
                                        format!("argument {canonical}: expected one argument"),
                                    ));
                                }
                                index += 1;
                                candidate.clone()
                            }
                        };
                        let Some(parsed) = parse_python_int(&value) else {
                            return Err(sub_error(
                                selected,
                                format!(
                                    "argument --number: invalid int value: {}",
                                    py_str_repr(&value)
                                ),
                            ));
                        };
                        number = Some(parsed);
                    }
                }
            }
        }
    }

    if let Some(selected) = command {
        let mut missing = Vec::new();
        if selected != Command::Repo {
            if repo.is_none() {
                missing.push("--repo");
            }
            if number.is_none() {
                missing.push("--number");
            }
        }
        if !missing.is_empty() {
            return Err(sub_error(
                selected,
                format!(
                    "the following arguments are required: {}",
                    missing.join(", ")
                ),
            ));
        }
    }
    if !extras.is_empty() {
        return Err(main_error(format!(
            "unrecognized arguments: {}",
            extras.join(" ")
        )));
    }
    if command.is_none() && !self_test {
        return Err(main_error(
            "choose issue, pr, release, repo, or --self-test".to_string(),
        ));
    }
    Ok(Parsed::Run(Args {
        root,
        json,
        self_test,
        command,
        repo,
        number,
        online,
        advance,
        apply,
    }))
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

    fn parse(arguments: &[&str]) -> Result<Parsed, ParseError> {
        parse_args(&args(arguments))
    }

    fn run(arguments: &[&str]) -> Args {
        match parse(arguments).expect("parses") {
            Parsed::Run(parsed) => parsed,
            Parsed::Help(_) => panic!("expected Run for {arguments:?}"),
        }
    }

    fn help(arguments: &[&str]) -> String {
        match parse(arguments).expect("parses") {
            Parsed::Help(text) => text,
            Parsed::Run(_) => panic!("expected Help for {arguments:?}"),
        }
    }

    fn error(arguments: &[&str]) -> String {
        match parse(arguments) {
            Err(error) => error.message,
            Ok(_) => panic!("must be rejected: {arguments:?}"),
        }
    }

    #[test]
    fn defaults_match_python() {
        let parsed = run(&["issue", "--repo", "owner/repo", "--number", "12"]);
        assert_eq!(parsed.root, ".");
        assert!(!parsed.json);
        assert!(!parsed.self_test);
        assert_eq!(parsed.command, Some(Command::Issue));
        assert_eq!(parsed.repo.as_deref(), Some("owner/repo"));
        assert_eq!(parsed.number, Some(12));
        assert!(!parsed.online);
        assert!(!parsed.advance);
        assert!(!parsed.apply);
        let parsed = run(&[
            "--root",
            "/tmp/x",
            "--json",
            "pr",
            "--repo",
            "o/r",
            "--number",
            "3",
            "--online",
            "--advance",
            "--apply",
        ]);
        assert_eq!(parsed.root, "/tmp/x");
        assert!(parsed.json);
        assert!(parsed.online && parsed.advance && parsed.apply);
        let parsed = run(&["repo"]);
        assert_eq!(parsed.command, Some(Command::Repo));
        assert_eq!(parsed.repo, None);
        assert_eq!(parsed.number, None);
    }

    #[test]
    fn equals_form_abbreviations_and_negative_numbers_match_argparse() {
        let parsed = run(&["--r", "/tmp/x", "--j", "issue", "--re=o/r", "--nu", "3"]);
        assert_eq!(parsed.root, "/tmp/x");
        assert!(parsed.json);
        assert_eq!(parsed.number, Some(3));
        assert_eq!(
            run(&["issue", "--repo", "o/r", "--number", "-3"]).number,
            Some(-3)
        );
        assert_eq!(
            run(&["issue", "--repo", "o/r", "--number", " 3 "]).number,
            Some(3)
        );
        assert_eq!(
            run(&["issue", "--repo", "o/r", "--number", "1_0"]).number,
            Some(10)
        );
        assert_eq!(
            error(&["issue", "--repo", "o/r", "--number", "3.0"]),
            "argument --number: invalid int value: '3.0'"
        );
        assert_eq!(
            error(&["issue", "--repo", "o/r", "--number", "0x10"]),
            "argument --number: invalid int value: '0x10'"
        );
        assert_eq!(
            error(&["issue", "--repo", "o/r", "--number", "+ 3 "]),
            "argument --number: invalid int value: '+ 3 '"
        );
    }

    #[test]
    fn usage_errors_match_python_wording() {
        assert_eq!(
            error(&[]),
            "choose issue, pr, release, repo, or --self-test"
        );
        assert_eq!(
            error(&["issue", "--repo", "o/r", "--number", "x"]),
            "argument --number: invalid int value: 'x'"
        );
        assert_eq!(
            error(&["issue", "--repo"]),
            "argument --repo: expected one argument"
        );
        assert_eq!(
            error(&["issue"]),
            "the following arguments are required: --repo, --number"
        );
        assert_eq!(error(&["repo", "--bad"]), "unrecognized arguments: --bad");
        assert_eq!(
            error(&["repo", "--online"]),
            "unrecognized arguments: --online"
        );
        assert_eq!(
            error(&["repo", "--repo", "o/r", "--number", "1"]),
            "unrecognized arguments: --repo o/r --number 1"
        );
        assert_eq!(
            error(&["issue", "--repo", "o/r", "--number", "1", "--advance"]),
            "unrecognized arguments: --advance"
        );
        assert_eq!(
            error(&["release", "--repo", "o/r", "--number", "1", "--apply"]),
            "unrecognized arguments: --apply"
        );
        assert_eq!(
            error(&["repo", "--root", "x"]),
            "unrecognized arguments: --root x"
        );
        assert_eq!(
            error(&["pr", "--repo", "o/r", "--number", "1", "--a"]),
            "ambiguous option: --a could match --advance, --apply"
        );
        assert_eq!(
            error(&["issue", "--repo", "o/r", "--number", "3", "--online=true"]),
            "argument --online: ignored explicit argument 'true'"
        );
        assert_eq!(error(&["--bogus"]), "unrecognized arguments: --bogus");
        assert_eq!(
            error(&["node"]),
            "argument command: invalid choice: 'node' (choose from 'issue', 'pr', 'release', 'repo')"
        );
        assert_eq!(error(&["repo", "--", "x"]), "unrecognized arguments: -- x");
        assert_eq!(
            error(&["--", "repo"]),
            "argument command: invalid choice: '--' (choose from 'issue', 'pr', 'release', 'repo')"
        );
        assert_eq!(
            error(&["--json=true", "repo"]),
            "argument --json: ignored explicit argument 'true'"
        );
    }

    #[test]
    fn help_is_immediate_and_matches_the_option_table() {
        for arguments in [&["--help"][..], &["-h"][..], &["-help"][..]] {
            let text = help(arguments);
            assert!(text.starts_with("usage: crafty workflow"));
            assert!(text.contains("--self-test"));
        }
        let text = help(&["issue", "--repo", "o/r", "--number", "3", "--help"]);
        assert!(text.starts_with("usage: crafty workflow issue"));
        assert!(text.contains("--online"));
        let text = help(&["pr", "--help"]);
        assert!(text.contains("--advance"));
        assert!(text.contains("--apply"));
        let text = help(&["repo", "--help"]);
        assert!(text.starts_with("usage: crafty workflow repo"));
    }

    #[test]
    fn self_test_flag_skips_the_command_requirement() {
        let parsed = run(&["--self-test"]);
        assert!(parsed.self_test);
        assert_eq!(parsed.command, None);
        // --self-test with a valid command still runs the self-test (the Python tool checks it
        // before dispatching).
        assert!(run(&["--self-test", "repo"]).self_test);
        assert!(run(&["--s"]).self_test);
    }

    #[test]
    fn subcommand_choices_reject_unknown_names() {
        assert_eq!(Command::parse("issue"), Some(Command::Issue));
        assert_eq!(Command::parse("pull"), None);
        assert_eq!(Command::Repo.as_str(), "repo");
    }
}
