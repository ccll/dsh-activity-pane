//! CLI plumbing shared by the Phase E1 commands (`provision`, `host-provision`, the Gitea session
//! commands and `image-preflight`).
//!
//! Every command takes its environment as an explicit map and its output streams as explicit
//! writers, so unit tests and `--self-test` never mutate the process environment (the Python tools
//! monkeypatch module globals for the same reason). [`process_env`] builds the real map once in
//! `main`.
//!
//! JSON config loading mirrors the Python tools' `cannot read <path>: <exc>` wording: the OSError
//! and `json.JSONDecodeError` strings come from [`crate::pyjson`], so the differential harness can
//! compare those error messages byte for byte.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::pyjson::{python_json_error, python_os_error, python_strip};
use crate::EXIT_USAGE;

pub(crate) type Env = BTreeMap<String, String>;

/// Captured output of one command invocation, so CLI behaviour is testable without spawning and
/// `--self-test` can assert on the exact report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    pub exit: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Outcome {
    pub(crate) fn ok(stdout: String) -> Self {
        Outcome {
            exit: crate::EXIT_OK,
            stdout,
            stderr: String::new(),
        }
    }

    pub(crate) fn fail(message: &str) -> Self {
        Outcome {
            exit: crate::EXIT_FAIL,
            stdout: String::new(),
            stderr: format!("{message}\n"),
        }
    }
}

/// Print a captured outcome and return its exit code (the `command` entry point of every module).
pub(crate) fn emit(outcome: &Outcome) -> i32 {
    print!("{}", outcome.stdout);
    eprint!("{}", outcome.stderr);
    outcome.exit
}

/// A CLI usage error message (`exit 2`); [`usage_exit`] adds the `crafty:` prefix and prints it.
pub(crate) fn usage(message: &str) -> String {
    message.to_string()
}

/// Print a CLI usage error exactly like `main.rs`'s `usage_error` and return `exit 2`.
pub(crate) fn usage_exit(message: &str) -> i32 {
    eprintln!("crafty: {message}");
    EXIT_USAGE
}

pub(crate) fn process_env() -> Env {
    std::env::vars().collect()
}

/// A raw environment value (Python `environ.get(name) or ""` is the caller's job).
pub(crate) fn env_value<'a>(env: &'a Env, name: &str) -> Option<&'a str> {
    env.get(name).map(String::as_str)
}

/// A stripped environment value; empty strings become `None` (Python `(... or "").strip()` checks).
pub(crate) fn env_trimmed(env: &Env, name: &str) -> Option<String> {
    env_value(env, name)
        .map(python_strip)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Python `os.path.expanduser("~")`: `$HOME` on POSIX.
pub(crate) fn home_dir(env: &Env) -> Option<PathBuf> {
    env_trimmed(env, "HOME").map(PathBuf::from)
}

/// Read one JSON file, mapping errors like the Python tools' `load_config`.
pub(crate) fn load_json(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|error| {
        format!(
            "cannot read {}: {}",
            path.display(),
            python_os_error(&error, &path.display().to_string())
        )
    })?;
    serde_json::from_str(&text).map_err(|error| {
        format!(
            "cannot read {}: {}",
            path.display(),
            python_json_error(&error, &text)
        )
    })
}

/// Python `str(value)` for a config field, treating a missing/mistyped value as empty.
pub(crate) fn config_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => crate::pyjson::py_str(other),
    }
}
