//! Shared `argparse` compatibility helpers for the Phase D1 subcommands.
//!
//! `claim`, `history`, `wait` and `runtime` replace Python tools whose CLI is parsed by `argparse`.
//! The port reproduces the observable contract: `--flag=value`, unambiguous long-option prefixes,
//! `-h/--help`, a usage block plus `<prog>: error: <message>` on stderr (exit 2), and the same error
//! wording for invalid `int`/choice values and missing/unknown arguments. The program name differs
//! (`claim_check.py` becomes `crafty claim`), which is the documented help/usage divergence noted in
//! each command module, and the differential harness compares the final `: error:` line after that
//! substitution.
//!
//! This module only holds the primitives; each command keeps its own option table so its defaults,
//! required set and validation stay visible in one place.

use crate::pyjson::{py_str_repr, python_strip};

/// A usage error: argparse prints the usage block and `prog: error: <message>` (exit 2).
#[derive(Debug)]
pub(crate) struct ParseError {
    pub usage: &'static str,
    pub program: String,
    pub message: String,
}

impl ParseError {
    /// The stderr text `argparse` writes for this error.
    pub(crate) fn stderr(&self) -> String {
        format!("{}{}: error: {}\n", self.usage, self.program, self.message)
    }
}

/// Result of resolving a long option against the command's option table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Resolution<T> {
    Known(T, &'static str),
    Unknown,
    /// Two or more options share the prefix; build the message with [`ambiguous_message`].
    Ambiguous,
}

/// `argparse` long-option resolution: exact match first, then a unique prefix; two or more prefix
/// matches are ambiguous (argparse prints every candidate in its option-table order).
pub(crate) fn resolve<T: Copy + PartialEq>(
    options: &[(&'static str, T)],
    name: &str,
) -> Resolution<T> {
    let long = format!("--{name}");
    if let Some((canonical, id)) = options.iter().find(|(option, _)| *option == long) {
        return Resolution::Known(*id, canonical);
    }
    let mut matches = options
        .iter()
        .filter(|(option, _)| option.starts_with(&long))
        .map(|(_, id)| *id);
    match (matches.next(), matches.next()) {
        (None, _) => Resolution::Unknown,
        (Some(id), None) => {
            let canonical = options
                .iter()
                .find(|(_, candidate)| *candidate == id)
                .map(|(option, _)| *option)
                .expect("matched option exists");
            Resolution::Known(id, canonical)
        }
        (Some(_), Some(_)) => Resolution::Ambiguous,
    }
}

/// `argparse`'s full ambiguous-option message, e.g.
/// `ambiguous option: --sel could match --self-test, --server`.
pub(crate) fn ambiguous_message<T>(name: &str, options: &[(&'static str, T)]) -> String {
    let long = format!("--{name}");
    let matches: Vec<&'static str> = options
        .iter()
        .filter(|(option, _)| option.starts_with(&long))
        .map(|(option, _)| *option)
        .collect();
    format!(
        "ambiguous option: --{name} could match {}",
        matches.join(", ")
    )
}

/// Split `name=value` inside a long-option token (`argparse` accepts `--flag=value`).
pub(crate) fn split_long(token: &str) -> (&str, Option<&str>) {
    let without = &token[2..];
    match without.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (without, None),
    }
}

/// `argparse` accepts a token starting with `-` as an option value when it looks like a negative
/// number (`-1`, `-1.5`, ...); anything else starting with `-` is parsed as an option.
pub(crate) fn is_value(argument: &str) -> bool {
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

/// Python `int(value)` for the `type=int` options: surrounding whitespace, optional sign, digits
/// with single underscores between them. Values outside `i64` are rejected (Python's `int` is
/// arbitrary-precision; real PR numbers, intervals and timeouts fit — documented in each module).
pub(crate) fn parse_python_int(value: &str) -> Option<i64> {
    let trimmed = python_strip(value);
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

/// `argparse`'s `argument <canonical>: invalid int value: <repr>` message.
pub(crate) fn invalid_int(canonical: &str, value: &str) -> String {
    format!(
        "argument {canonical}: invalid int value: {}",
        py_str_repr(value)
    )
}

/// `argparse`'s `argument <canonical>: invalid choice: <repr> (choose from <choices>)` message.
pub(crate) fn invalid_choice(canonical: &str, value: &str, choices: &[&str]) -> String {
    format!(
        "argument {canonical}: invalid choice: {} (choose from {})",
        py_str_repr(value),
        choices
            .iter()
            .map(|choice| py_str_repr(choice))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// `argparse`'s `argument <canonical>: expected one argument` message.
pub(crate) fn expected_one_argument(canonical: &str) -> String {
    format!("argument {canonical}: expected one argument")
}

/// `argparse`'s `argument <canonical>: ignored explicit argument <repr>` message.
pub(crate) fn ignored_explicit_argument(canonical: &str, value: &str) -> String {
    format!(
        "argument {canonical}: ignored explicit argument {}",
        py_str_repr(value)
    )
}

/// `argparse`'s `unrecognized arguments: <joined>` message, or `None` when nothing was collected.
pub(crate) fn unrecognized(arguments: &[String]) -> Option<String> {
    if arguments.is_empty() {
        None
    } else {
        Some(format!("unrecognized arguments: {}", arguments.join(" ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Option {
        Help,
        Server,
        SelfTest,
    }

    const OPTIONS: [(&str, Option); 3] = [
        ("--help", Option::Help),
        ("--server", Option::Server),
        ("--self-test", Option::SelfTest),
    ];

    #[test]
    fn long_option_resolution_matches_argparse() {
        assert_eq!(
            resolve(&OPTIONS, "help"),
            Resolution::Known(Option::Help, "--help")
        );
        assert_eq!(
            resolve(&OPTIONS, "server"),
            Resolution::Known(Option::Server, "--server")
        );
        assert_eq!(resolve(&OPTIONS, "nothing"), Resolution::Unknown);
        // `--se` is ambiguous between --server and --self-test.
        assert_eq!(resolve(&OPTIONS, "se"), Resolution::Ambiguous);
        assert_eq!(
            ambiguous_message("se", &OPTIONS),
            "ambiguous option: --se could match --server, --self-test"
        );
    }

    #[test]
    fn split_long_and_negative_values_match_argparse() {
        assert_eq!(split_long("--pr=42"), ("pr", Some("42")));
        assert_eq!(split_long("--pr"), ("pr", None));
        assert!(is_value("-1"));
        assert!(is_value("-1.5"));
        assert!(is_value("-"));
        assert!(is_value("plain"));
        assert!(!is_value("--pr"));
        assert!(!is_value("-1.5.6"));
        assert!(!is_value("-x"));
    }

    #[test]
    fn python_int_and_error_wording_match_argparse() {
        assert_eq!(parse_python_int(" 42 "), Some(42));
        assert_eq!(parse_python_int("-7"), Some(-7));
        assert_eq!(parse_python_int("+8"), Some(8));
        assert_eq!(parse_python_int("1_000"), Some(1000));
        assert_eq!(parse_python_int("_1"), None);
        assert_eq!(parse_python_int("1_"), None);
        assert_eq!(parse_python_int(""), None);
        assert_eq!(parse_python_int("1.5"), None);
        assert_eq!(
            invalid_int("--pr", "x"),
            "argument --pr: invalid int value: 'x'"
        );
        assert_eq!(
            invalid_choice("--until", "blue", &["green", "ready"]),
            "argument --until: invalid choice: 'blue' (choose from 'green', 'ready')"
        );
        assert_eq!(
            expected_one_argument("--prs"),
            "argument --prs: expected one argument"
        );
        assert_eq!(
            ignored_explicit_argument("--json", "x"),
            "argument --json: ignored explicit argument 'x'"
        );
        assert_eq!(
            unrecognized(&["--bad".to_string(), "extra".to_string()]),
            Some("unrecognized arguments: --bad extra".to_string())
        );
        assert_eq!(unrecognized(&[]), None);
    }
}
