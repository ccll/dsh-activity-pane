//! `--flag` parsing for `crafty wait`, following `pr_wait.py`'s `argparse` contract.
//!
//! Same option names, defaults and choices as the Python tool; the program name in the usage /
//! help text is `crafty wait` instead of `pr_wait.py` (documented in `wait::mod`). `--pr` is not an
//! argparse-required option: the Python tool calls `parser.error("--pr is required")` after parsing,
//! so that message keeps argparse's usage-block shape.

use crate::argparse::{
    ambiguous_message, expected_one_argument, ignored_explicit_argument, invalid_choice,
    invalid_int, is_value, parse_python_int, resolve, split_long, unrecognized, ParseError,
    Resolution,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Args {
    pub pr: Option<i64>,
    pub until: String,
    pub interval: i64,
    pub timeout: i64,
    pub host: Option<String>,
    pub server: Option<String>,
    pub json: bool,
    pub self_test: bool,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            pr: None,
            until: "ready".to_string(),
            interval: 90,
            timeout: 1800,
            host: None,
            server: None,
            json: false,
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
usage: crafty wait [-h] [--pr PR] [--until {green,ready}] [--interval INTERVAL]
                   [--timeout TIMEOUT] [--host {github,gitea}] [--server SERVER]
                   [--json] [--self-test]
";

const MAIN_HELP: &str = "\
usage: crafty wait [-h] [--pr PR] [--until {green,ready}] [--interval INTERVAL]
                   [--timeout TIMEOUT] [--host {github,gitea}] [--server SERVER]
                   [--json] [--self-test]

Read-only CI/review watcher for a pull request.

Prints one line per real state change and exits when there is something to do. It never writes to
the host, never merges and never re-runs a job. Host: inferred from the origin remote; override with
--host github|gitea and --server URL. Auth: GITHUB_TOKEN or GH_TOKEN (GitHub); GITEA_TOKEN (Gitea)
— read-only scopes are enough.

options:
  -h, --help            show this help message and exit
  --pr PR               pull request number
  --until {green,ready}
  --interval INTERVAL   seconds between polls (min 60)
  --timeout TIMEOUT     give up after this many seconds (exit 4)
  --host {github,gitea}
  --server SERVER       Gitea base URL, e.g. https://gitea.example.com
  --json                one JSON object per state change
  --self-test           run the offline verdict tests
";

const UNTIL_CHOICES: [&str; 2] = ["green", "ready"];
const HOST_CHOICES: [&str; 2] = ["github", "gitea"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flag {
    Help,
    Pr,
    Until,
    Interval,
    Timeout,
    Host,
    Server,
    Json,
    SelfTest,
}

const FLAGS: [(&str, Flag); 9] = [
    ("--help", Flag::Help),
    ("--pr", Flag::Pr),
    ("--until", Flag::Until),
    ("--interval", Flag::Interval),
    ("--timeout", Flag::Timeout),
    ("--host", Flag::Host),
    ("--server", Flag::Server),
    ("--json", Flag::Json),
    ("--self-test", Flag::SelfTest),
];

fn error(message: String) -> ParseError {
    ParseError {
        usage: MAIN_USAGE,
        program: "crafty wait".to_string(),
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

fn take_int(
    canonical: &'static str,
    inline: Option<&str>,
    arguments: &[String],
    index: &mut usize,
) -> Result<i64, ParseError> {
    let value = take_value(canonical, inline, arguments, index)?;
    parse_python_int(&value).ok_or_else(|| error(invalid_int(canonical, &value)))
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
            Flag::Json | Flag::SelfTest => {
                if let Some(value) = inline {
                    return Err(error(ignored_explicit_argument(canonical, value)));
                }
                if flag == Flag::Json {
                    args.json = true;
                } else {
                    args.self_test = true;
                }
            }
            Flag::Pr => args.pr = Some(take_int(canonical, inline, arguments, &mut index)?),
            Flag::Interval => {
                args.interval = take_int(canonical, inline, arguments, &mut index)?;
            }
            Flag::Timeout => {
                args.timeout = take_int(canonical, inline, arguments, &mut index)?;
            }
            Flag::Until => {
                let value = take_value(canonical, inline, arguments, &mut index)?;
                if !UNTIL_CHOICES.contains(&value.as_str()) {
                    return Err(error(invalid_choice(canonical, &value, &UNTIL_CHOICES)));
                }
                args.until = value;
            }
            Flag::Host => {
                let value = take_value(canonical, inline, arguments, &mut index)?;
                if !HOST_CHOICES.contains(&value.as_str()) {
                    return Err(error(invalid_choice(canonical, &value, &HOST_CHOICES)));
                }
                args.host = Some(value);
            }
            Flag::Server => {
                args.server = Some(take_value(canonical, inline, arguments, &mut index)?);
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

    fn parse(arguments: &[&str]) -> Result<Parsed, String> {
        let arguments: Vec<String> = arguments
            .iter()
            .map(|argument| (*argument).to_string())
            .collect();
        parse_args(&arguments).map_err(|error| error.stderr())
    }

    #[test]
    fn parses_wait_options_with_python_defaults() {
        let Parsed::Run(parsed) = parse(&["--pr", "7"]).expect("parses") else {
            panic!("expected run");
        };
        assert_eq!(parsed.pr, Some(7));
        assert_eq!(parsed.until, "ready");
        assert_eq!(parsed.interval, 90);
        assert_eq!(parsed.timeout, 1800);
        assert_eq!(parsed.host, None);
        assert_eq!(parsed.server, None);
        assert!(!parsed.json);
        assert!(!parsed.self_test);
        let Parsed::Run(parsed) = parse(&[
            "--pr=7",
            "--until",
            "green",
            "--interval",
            "10",
            "--timeout",
            "60",
            "--host",
            "gitea",
            "--server",
            "https://gitea.example.com",
            "--json",
        ])
        .expect("parses") else {
            panic!("expected run");
        };
        assert_eq!(parsed.until, "green");
        assert_eq!(parsed.interval, 10);
        assert_eq!(parsed.timeout, 60);
        assert_eq!(parsed.host.as_deref(), Some("gitea"));
        assert_eq!(parsed.server.as_deref(), Some("https://gitea.example.com"));
        assert!(parsed.json);
    }

    #[test]
    fn usage_errors_match_argparse() {
        let failure = parse(&["--pr", "x"]).expect_err("invalid int");
        assert!(failure.ends_with("crafty wait: error: argument --pr: invalid int value: 'x'\n"));
        let failure = parse(&["--until", "blue"]).expect_err("choice");
        assert!(failure.ends_with(
            "crafty wait: error: argument --until: invalid choice: 'blue' (choose from 'green', 'ready')\n"
        ));
        let failure = parse(&["--host", "gitlab"]).expect_err("host choice");
        assert!(failure.ends_with(
            "crafty wait: error: argument --host: invalid choice: 'gitlab' (choose from 'github', 'gitea')\n"
        ));
        let failure = parse(&["--bad"]).expect_err("unknown");
        assert!(failure.ends_with("crafty wait: error: unrecognized arguments: --bad\n"));
        let failure = parse(&["--server"]).expect_err("missing value");
        assert!(failure.ends_with("crafty wait: error: argument --server: expected one argument\n"));
    }

    #[test]
    fn help_is_printed_for_h() {
        let Parsed::Help(text) = parse(&["-h"]).expect("help") else {
            panic!("expected help");
        };
        assert!(text.starts_with("usage: crafty wait"));
        assert!(text.contains("--self-test"));
    }
}
