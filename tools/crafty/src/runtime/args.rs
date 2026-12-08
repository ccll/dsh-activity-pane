//! `--flag` parsing for `crafty runtime`, following `agent_runtime.py`'s `argparse` contract.
//!
//! The wrapper (`crafty runtime --role ...`) keeps the Python tool's options, required set and
//! validation (`--role` required, `--phase` only for reviewers, reviewer requires a phase). The
//! bundled pi adapter (`crafty runtime pi`) has no options: like `agent_pi_runtime.py`, it reads one
//! request object from stdin and ignores its argv, so trailing tokens are accepted and ignored.

use crate::argparse::{
    ambiguous_message, expected_one_argument, ignored_explicit_argument, invalid_choice, is_value,
    resolve, split_long, unrecognized, ParseError, Resolution,
};

/// Subcommand mode selected by the first positional token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Parsed {
    Help(String),
    Wrapper(WrapperArgs),
    Pi,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct WrapperArgs {
    pub role: Option<String>,
    pub phase: Option<String>,
    pub target: String,
    pub plan_file: String,
}

const MAIN_USAGE: &str = "\
usage: crafty runtime [-h] --role ROLE [--phase {plan,code}] [--target TARGET]
                      [--plan-file PLAN_FILE]
";

const MAIN_HELP: &str = "\
usage: crafty runtime [-h] --role ROLE [--phase {plan,code}] [--target TARGET]
                      [--plan-file PLAN_FILE]

Run the configured one-shot agent runtime and validate its JSON result.

The command is intentionally external: set CRAFTY_AGENT_COMMAND (or
agent_runtime.command in .crafty.json) to a real agent CLI/adapter. A runtime
receives the request as JSON on stdin and must print exactly one JSON object on
stdout. `crafty runtime pi` is the bundled pi adapter: it reads the same request
object on stdin, runs pi in the workspace and normalizes the result.

options:
  -h, --help            show this help message and exit
  --role ROLE
  --phase {plan,code}
  --target TARGET
  --plan-file PLAN_FILE
";

const PHASES: [&str; 2] = ["plan", "code"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flag {
    Help,
    Role,
    Phase,
    Target,
    PlanFile,
}

const FLAGS: [(&str, Flag); 5] = [
    ("--help", Flag::Help),
    ("--role", Flag::Role),
    ("--phase", Flag::Phase),
    ("--target", Flag::Target),
    ("--plan-file", Flag::PlanFile),
];

fn error(message: String) -> ParseError {
    ParseError {
        usage: MAIN_USAGE,
        program: "crafty runtime".to_string(),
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
    if arguments.first().map(String::as_str) == Some("pi") {
        return Ok(Parsed::Pi);
    }
    let mut parsed = WrapperArgs::default();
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
            Flag::Role => {
                parsed.role = Some(take_value(canonical, inline, arguments, &mut index)?);
            }
            Flag::Phase => {
                let value = take_value(canonical, inline, arguments, &mut index)?;
                if !PHASES.contains(&value.as_str()) {
                    return Err(error(invalid_choice(canonical, &value, &PHASES)));
                }
                parsed.phase = Some(value);
            }
            Flag::Target => parsed.target = take_value(canonical, inline, arguments, &mut index)?,
            Flag::PlanFile => {
                parsed.plan_file = take_value(canonical, inline, arguments, &mut index)?;
            }
        }
    }
    // argparse reports a missing required option before unknown arguments.
    if parsed.role.is_none() {
        return Err(error(
            "the following arguments are required: --role".to_string(),
        ));
    }
    if let Some(message) = unrecognized(&extras) {
        return Err(error(message));
    }
    let role = parsed.role.as_deref().unwrap_or_default();
    let reviewer = role == "reviewer";
    if reviewer && parsed.phase.is_none() {
        return Err(error(
            "--role reviewer requires --phase plan or --phase code".to_string(),
        ));
    }
    if !reviewer && parsed.phase.is_some() {
        return Err(error(
            "--phase is only valid with --role reviewer".to_string(),
        ));
    }
    Ok(Parsed::Wrapper(parsed))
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
    fn parses_the_wrapper_contract() {
        let Parsed::Wrapper(parsed) = parse(&[
            "--role",
            "reviewer",
            "--phase",
            "plan",
            "--target",
            "owner/repo#12",
            "--plan-file",
            "plan.txt",
        ])
        .expect("parses") else {
            panic!("expected wrapper");
        };
        assert_eq!(parsed.role.as_deref(), Some("reviewer"));
        assert_eq!(parsed.phase.as_deref(), Some("plan"));
        assert_eq!(parsed.target, "owner/repo#12");
        assert_eq!(parsed.plan_file, "plan.txt");
    }

    #[test]
    fn parses_the_pi_adapter_and_ignores_its_argv() {
        assert_eq!(parse(&["pi"]).expect("pi"), Parsed::Pi);
        assert_eq!(
            parse(&["pi", "--anything", "else"]).expect("pi ignores argv"),
            Parsed::Pi
        );
    }

    #[test]
    fn validates_role_phase_contract_like_python() {
        let failure = parse(&["--role", "reviewer"]).expect_err("reviewer needs phase");
        assert!(failure.ends_with(
            "crafty runtime: error: --role reviewer requires --phase plan or --phase code\n"
        ));
        let failure = parse(&["--role", "planner", "--phase", "plan"]).expect_err("phase");
        assert!(failure
            .ends_with("crafty runtime: error: --phase is only valid with --role reviewer\n"));
        let failure = parse(&[]).expect_err("role required");
        assert!(failure
            .ends_with("crafty runtime: error: the following arguments are required: --role\n"));
        let failure = parse(&["--role", "planner", "--phase", "other"]).expect_err("choice");
        assert!(failure.ends_with(
            "crafty runtime: error: argument --phase: invalid choice: 'other' (choose from 'plan', 'code')\n"
        ));
        // argparse reports a missing required --role before unknown arguments.
        let failure = parse(&["--bad"]).expect_err("missing role first");
        assert!(failure
            .ends_with("crafty runtime: error: the following arguments are required: --role\n"));
        let failure = parse(&["--role", "planner", "--bad"]).expect_err("unknown");
        assert!(failure.ends_with("crafty runtime: error: unrecognized arguments: --bad\n"));
        let failure = parse(&["--target"]).expect_err("missing value");
        assert!(
            failure.ends_with("crafty runtime: error: argument --target: expected one argument\n")
        );
    }

    #[test]
    fn help_is_printed_for_h() {
        let Parsed::Help(text) = parse(&["-h"]).expect("help") else {
            panic!("expected help");
        };
        assert!(text.starts_with("usage: crafty runtime"));
        assert!(text.contains("runtime pi"));
    }
}
