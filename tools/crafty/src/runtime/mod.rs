//! `crafty runtime` — run the configured one-shot agent runtime, or the bundled pi adapter.
//!
//! This is the Phase D1 port of `crafty/templates/tools/agent_runtime.py` and
//! `crafty/templates/tools/agent_pi_runtime.py`; the Python tools remain the semantic baseline until
//! the Phase F switch. Two modes share one command:
//!
//! - `crafty runtime --role ROLE [--phase plan|code] [--target T] [--plan-file F]` is the thin
//!   wrapper: it reads `.crafty.json` `agent_runtime` (or `CRAFTY_AGENT_COMMAND`), sends one JSON
//!   request to the external command on stdin, and validates/prints exactly one JSON result object.
//! - `crafty runtime pi` is the bundled pi adapter: it reads the same request object on stdin, builds
//!   the pi prompt from the issue/PR context and the checked-out HEAD, runs `pi` and normalizes the
//!   result (severity vocabulary, `next_stage`, `plan_sha`/`head_sha`). It never merges or publishes.
//!
//! Exit codes (both modes): 0 one valid result object was printed; 2 configuration, runtime or result
//! validation error. The wrapper's external command is executed as `/bin/bash -c <command>` in the
//! project root with `CRAFTY_ROLE`/`CRAFTY_PHASE`/`CRAFTY_TARGET`/`CRAFTY_PLAN_FILE`/
//! `CRAFTY_REQUEST_JSON` exported, exactly like the Python tool.
//!
//! ## Known Phase D1 divergences (documented, not silent)
//!
//! The differential harness (`tests/parity_runtime.rs`) runs the Python tools and this port on the
//! same project root, fake host CLIs (`gi`/`tea`/`pi`) and fixture configurations, requiring
//! byte-identical exit codes and stderr and byte-identical recorded requests/prompts/argv; the result
//! JSON is compared semantically (see the object-order divergence below). Remaining differences:
//!
//! - Usage/help program name: argparse prints `agent_runtime.py`; the port prints
//!   `crafty runtime` with the same option table and error wording. `runtime pi` ignores trailing
//!   argv like the Python adapter does.
//! - argparse's `(choose from ...)` list spelling depends on the host Python version (<= 3.12
//!   quotes each name, 3.14+ does not); the port pins one spelling and the differential harness
//!   normalises the quoting on both sides, so the harness is independent of the Python release.
//! - Project root: the Python tools derive it from the script location (`tools/agent_runtime.py` ->
//!   project root); the port uses the current directory (the workspace root in `agent.yml`), or
//!   `CRAFTY_ROOT` when set. The harness pins both to the same directory.
//! - Result JSON key order: `serde_json` sorts object keys, Python preserves the agent's order; the
//!   harness compares the success stdout semantically. Exotic float spellings follow serde.
//! - Timeout test hook: `CRAFTY_RUNTIME_TIMEOUT` (wrapper) and `CRAFTY_PI_TIMEOUT` (adapter) inject a
//!   short timeout so tests never wait `max_minutes`/1800s. Python has no such variable; the harness
//!   does not compare timeout text because the elapsed time is not reproducible.
//! - Python traceback paths become clean exit-2 errors instead of tracebacks: a missing external
//!   command (`FileNotFoundError`, Python exits 1), a request that is not an object or has no `role`
//!   (`AttributeError`/`KeyError`, Python exits 1), `max_minutes` that is not an integer
//!   (`ValueError`, Python exits 1), or a non-object `.crafty.json agent_runtime`. Real
//!   configurations are objects with integer `max_minutes`; the message wording is the port's.
//! - Relative `--plan-file` is resolved against the current directory (as Python's `Path` does); the
//!   project root is used for `.crafty.json`, the child working directory and `workspace`.
//! - Real hosts are not contacted by the tests: fake `tea`/`git`/`pi` executables replay fixed
//!   payloads and record their argv/stdin; the command lines themselves are the Python tools'
//!   verbatim contract and are compared in the harness.

mod args;
mod json;
mod pi;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::host::{run_command_with_options, RunError, RunOptions};
use crate::pyjson::{
    absolute_path, py_repr, py_str, py_truthy, python_json_error, python_os_error, python_strip,
};
use crate::{EXIT_OK, EXIT_USAGE};

use args::{Parsed, WrapperArgs};
use json::Request;

const ALLOWED_STATUS: [&str; 4] = ["pass", "fail", "needs_owner", "blocked"];

/// Captured output of one invocation, so CLI behaviour is unit-testable without spawning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub exit: i32,
    pub stdout: String,
    pub stderr: String,
}

/// The execution context: project root plus the environment snapshot the Python tools read
/// (`os.environ`). Tests construct it directly so they never mutate the process environment.
#[derive(Clone)]
pub(crate) struct RuntimeEnv {
    pub root: PathBuf,
    pub vars: Vec<(String, String)>,
}

impl RuntimeEnv {
    fn capture() -> Self {
        let root = match std::env::var("CRAFTY_ROOT") {
            Ok(value) if !value.is_empty() => absolute_path(Path::new(&value)),
            _ => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        };
        RuntimeEnv {
            root,
            vars: std::env::vars().collect(),
        }
    }

    /// `os.environ.get(key)` (the last duplicate wins, matching a fresh environment copy).
    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.vars
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    /// Python `os.environ.copy()` plus the overrides the child step receives.
    fn with(&self, extra: Vec<(String, String)>) -> Vec<(String, String)> {
        let mut vars = self.vars.clone();
        vars.extend(extra);
        vars
    }

    /// Resolve a CLI name against this environment's `PATH` (the Python tools let the OS do it;
    /// resolving here keeps the same search but works with a test-provided environment). `None`
    /// means the executable was not found, which is Python's `FileNotFoundError`/`OSError` case.
    pub(crate) fn resolve_optional(&self, name: &str) -> Option<PathBuf> {
        if name.contains('/') {
            let path = PathBuf::from(name);
            return crate::host::which_candidate(&path).then_some(path);
        }
        let path = self.get("PATH").unwrap_or("/usr/bin:/bin");
        for directory in path.split(':') {
            let candidate = Path::new(directory).join(name);
            if crate::host::which_candidate(&candidate) {
                return Some(candidate);
            }
        }
        None
    }
}

/// Run the subcommand, print its output, and return the process exit code.
pub fn command(arguments: &[String]) -> i32 {
    let outcome = execute(arguments);
    print!("{}", outcome.stdout);
    eprint!("{}", outcome.stderr);
    outcome.exit
}

/// Run the subcommand with the real stdin (`runtime pi` reads the request object).
pub fn execute(arguments: &[String]) -> Outcome {
    execute_with(arguments, &mut std::io::stdin(), &RuntimeEnv::capture())
}

fn execute_with<R: Read>(arguments: &[String], stdin: &mut R, env: &RuntimeEnv) -> Outcome {
    match args::parse_args(arguments) {
        Err(error) => Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: error.stderr(),
        },
        Ok(Parsed::Help(text)) => Outcome {
            exit: EXIT_OK,
            stdout: text,
            stderr: String::new(),
        },
        Ok(Parsed::Wrapper(wrapper)) => wrapper_outcome(&wrapper, env),
        Ok(Parsed::Pi) => {
            let mut text = String::new();
            if let Err(error) = stdin.read_to_string(&mut text) {
                return Outcome {
                    exit: EXIT_USAGE,
                    stdout: String::new(),
                    stderr: format!("agent_pi_runtime: invalid request JSON: {error}\n"),
                };
            }
            pi::outcome(&text, env)
        }
    }
}

// --------------------------------------------------------------------------- wrapper

fn wrapper_outcome(args: &WrapperArgs, env: &RuntimeEnv) -> Outcome {
    match wrapper_run(args, env) {
        Ok(result) => Outcome {
            exit: EXIT_OK,
            stdout: format!("{}\n", json::pretty(&result)),
            stderr: String::new(),
        },
        Err(message) => Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!("agent_runtime: {message}\n"),
        },
    }
}

fn wrapper_run(args: &WrapperArgs, env: &RuntimeEnv) -> Result<Value, String> {
    let config = load_config(env)?;
    let command = select_command(&config, env)?;
    let request = build_request(args, env)?;
    let max_minutes = max_minutes(&config)?;
    let timeout_seconds = timeout_seconds(max_minutes, env);
    let child_env = env.with(request.environment());
    let compact = request.compact_json();
    let command_line = vec!["/bin/bash".to_string(), "-c".to_string(), command.clone()];
    let started = Instant::now();
    let output = run_command_with_options(
        &command_line,
        &RunOptions {
            timeout: Duration::from_secs(timeout_seconds),
            input: Some(&compact),
            cwd: Some(&env.root),
            env: &child_env,
        },
    )
    .map_err(|error| match error {
        RunError::Timeout { .. } => {
            format!("agent runtime timed out after {timeout_seconds}s")
        }
        RunError::NotFound(program) => {
            format!("cannot run the agent runtime: command not found: {program}")
        }
        RunError::Spawn { program, error } => {
            format!("cannot run the agent runtime: {program}: {error}")
        }
    })?;
    let elapsed = started.elapsed().as_secs_f64();
    if output.code != 0 {
        let stderr = python_strip(&output.stderr);
        let stderr: String = stderr.chars().take(2000).collect();
        return Err(format!(
            "agent runtime exited {} after {elapsed:.1}s: {stderr}",
            output.code
        ));
    }
    parse_result(&output.stdout)
}

fn config_path(env: &RuntimeEnv) -> PathBuf {
    env.root.join(".crafty.json")
}

fn load_config(env: &RuntimeEnv) -> Result<Value, String> {
    let path = config_path(env);
    let text = std::fs::read_to_string(&path).map_err(|error| {
        format!(
            "cannot read .crafty.json: {}",
            python_os_error(&error, &path.display().to_string())
        )
    })?;
    serde_json::from_str(&text).map_err(|error| {
        format!(
            "cannot read .crafty.json: {}",
            python_json_error(&error, &text)
        )
    })
}

/// `config.get("agent_runtime") or {}`: a non-object value is treated as an empty map (Python raises
/// `AttributeError`; documented divergence).
fn runtime_config(config: &Value) -> &Value {
    match config.get("agent_runtime") {
        Some(value) if value.is_object() => value,
        _ => {
            static EMPTY: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
            EMPTY.get_or_init(|| Value::Object(serde_json::Map::new()))
        }
    }
}

fn select_command(config: &Value, env: &RuntimeEnv) -> Result<String, String> {
    let mut command = python_strip(env.get("CRAFTY_AGENT_COMMAND").unwrap_or("")).to_string();
    if command.is_empty() {
        if let Some(value) = runtime_config(config).get("command") {
            if py_truthy(value) {
                command = python_strip(&py_str(value)).to_string();
            }
        }
    }
    if command.is_empty() {
        return Err(
            "CRAFTY_AGENT_COMMAND is empty and agent_runtime.command is not configured".to_string(),
        );
    }
    Ok(command)
}

fn build_request(args: &WrapperArgs, env: &RuntimeEnv) -> Result<Request, String> {
    let mut request = Request {
        role: args.role.clone().unwrap_or_default(),
        phase: args.phase.clone(),
        target: args.target.clone(),
        plan_file: args.plan_file.clone(),
        workspace: env.root.display().to_string(),
        plan: None,
    };
    if !args.plan_file.is_empty() {
        let path = PathBuf::from(&args.plan_file);
        let text = std::fs::read_to_string(&path).map_err(|error| {
            format!(
                "cannot read --plan-file: {}",
                python_os_error(&error, &args.plan_file)
            )
        })?;
        request.plan = Some(text);
    }
    Ok(request)
}

fn max_minutes(config: &Value) -> Result<i64, String> {
    let runtime = runtime_config(config);
    match runtime.get("max_minutes") {
        Some(value) if py_truthy(value) => crate::pyjson::python_int(value).ok_or_else(|| {
            "agent_runtime.max_minutes is not an integer (Python raises ValueError here)"
                .to_string()
        }),
        _ => Ok(30),
    }
}

/// `max_minutes * 60`, or the test hook `CRAFTY_RUNTIME_TIMEOUT` (seconds).
fn timeout_seconds(max_minutes: i64, env: &RuntimeEnv) -> u64 {
    if let Some(value) = env.get("CRAFTY_RUNTIME_TIMEOUT") {
        if let Ok(seconds) = value.parse::<u64>() {
            return seconds;
        }
    }
    u64::try_from(max_minutes.saturating_mul(60).max(0)).unwrap_or(0)
}

/// Python `parse_result`: exactly one JSON object with an allowed `status` and a non-empty `summary`.
pub(crate) fn parse_result(stdout: &str) -> Result<Value, String> {
    let text = python_strip(stdout);
    if text.is_empty() {
        return Err("agent runtime printed no JSON".to_string());
    }
    let result = match serde_json::from_str::<Value>(text) {
        Ok(value) => value,
        Err(_) => {
            // Some CLIs add a banner. Accept only a single trailing JSON object;
            // never scan for arbitrary embedded JSON.
            let start = text.find('{');
            let end = text.rfind('}');
            match (start, end) {
                (Some(start), Some(end)) if end > start => {
                    let slice = &text[start..=end];
                    serde_json::from_str::<Value>(slice).map_err(|error| {
                        format!(
                            "agent runtime stdout is not JSON: {}",
                            python_json_error(&error, slice)
                        )
                    })?
                }
                _ => return Err("agent runtime stdout is not JSON".to_string()),
            }
        }
    };
    if !result.is_object() {
        return Err("agent runtime result must be a JSON object".to_string());
    }
    let status = result.get("status");
    let valid = status
        .and_then(Value::as_str)
        .is_some_and(|status| ALLOWED_STATUS.contains(&status));
    if !valid {
        return Err(format!(
            "agent runtime result has invalid status {}",
            status.map(py_repr).unwrap_or_else(|| "None".to_string())
        ));
    }
    let summary = result.get("summary").and_then(Value::as_str);
    if !summary.is_some_and(|summary| !python_strip(summary).is_empty()) {
        return Err("agent runtime result has no summary".to_string());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_with(root: &Path, vars: &[(&str, &str)]) -> RuntimeEnv {
        RuntimeEnv {
            root: root.to_path_buf(),
            vars: vars
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect(),
        }
    }

    struct Workspace {
        directory: PathBuf,
    }

    impl Workspace {
        fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
            let directory = std::env::temp_dir().join(format!(
                "crafty-runtime-{tag}-{}-{counter}",
                std::process::id()
            ));
            std::fs::create_dir_all(&directory).expect("create workspace");
            Workspace { directory }
        }

        fn write(&self, relative: &str, contents: &str) -> PathBuf {
            let path = self.directory.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create parent");
            }
            std::fs::write(&path, contents).expect("write fixture");
            path
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    fn parse_result_cases() {
        assert_eq!(
            parse_result("{\"status\": \"pass\", \"summary\": \"ok\"}")
                .expect("valid")
                .get("status"),
            Some(&Value::from("pass"))
        );
        assert_eq!(
            parse_result("banner\n{\"status\": \"pass\", \"summary\": \"ok\"}\n")
                .expect("banner")
                .get("summary"),
            Some(&Value::from("ok"))
        );
        assert_eq!(
            parse_result("not json").expect_err("no json"),
            "agent runtime stdout is not JSON"
        );
        assert_eq!(
            parse_result("").expect_err("empty"),
            "agent runtime printed no JSON"
        );
        assert_eq!(
            parse_result("[1, 2]").expect_err("array"),
            "agent runtime result must be a JSON object"
        );
        assert_eq!(
            parse_result("{\"status\": \"ok\", \"summary\": \"x\"}").expect_err("status"),
            "agent runtime result has invalid status 'ok'"
        );
        assert_eq!(
            parse_result("{\"summary\": \"x\"}").expect_err("missing status"),
            "agent runtime result has invalid status None"
        );
        assert_eq!(
            parse_result("{\"status\": \"pass\", \"summary\": \"  \"}").expect_err("summary"),
            "agent runtime result has no summary"
        );
        assert_eq!(
            parse_result("{\"status\": \"pass\", \"summary\": 5}").expect_err("summary type"),
            "agent runtime result has no summary"
        );
    }

    #[test]
    fn parse_result_matches_python() {
        parse_result_cases();
    }

    #[test]
    fn wrapper_requires_a_configured_command() {
        let workspace = Workspace::new("no-command");
        workspace.write(".crafty.json", "{\"agent_runtime\": {}}");
        let env = env_with(&workspace.directory, &[]);
        let outcome = wrapper_outcome(
            &WrapperArgs {
                role: Some("planner".to_string()),
                ..WrapperArgs::default()
            },
            &env,
        );
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(
            outcome.stderr,
            "agent_runtime: CRAFTY_AGENT_COMMAND is empty and agent_runtime.command is not configured\n"
        );
    }

    #[test]
    fn wrapper_reports_missing_and_invalid_config() {
        let workspace = Workspace::new("config");
        let env = env_with(&workspace.directory, &[]);
        let outcome = wrapper_outcome(
            &WrapperArgs {
                role: Some("planner".to_string()),
                ..WrapperArgs::default()
            },
            &env,
        );
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(
            outcome.stderr,
            format!(
                "agent_runtime: cannot read .crafty.json: [Errno 2] No such file or directory: '{}/.crafty.json'\n",
                workspace.directory.display()
            )
        );
        workspace.write(".crafty.json", "{bad json");
        let outcome = wrapper_outcome(
            &WrapperArgs {
                role: Some("planner".to_string()),
                ..WrapperArgs::default()
            },
            &env,
        );
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(
            outcome.stderr,
            "agent_runtime: cannot read .crafty.json: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn wrapper_runs_the_external_command_and_prints_the_result() {
        let workspace = Workspace::new("command");
        let agent = workspace.write(
            "tools/agent",
            "#!/usr/bin/env bash\nset -u\ncat > \"$FAKE_STATE/stdin\"\nprintf '%s' \"$CRAFTY_REQUEST_JSON\" > \"$FAKE_STATE/request\"\nprintf '%s' \"$CRAFTY_ROLE\" > \"$FAKE_STATE/role\"\nprintf '%s' '{\"status\": \"pass\", \"summary\": \"done\"}'\n",
        );
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&agent).expect("stat agent").permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&agent, permissions).expect("chmod agent");
        }
        workspace.write(
            ".crafty.json",
            &format!(
                "{{\"agent_runtime\": {{\"command\": \"{}\", \"max_minutes\": 1}}}}",
                agent.display()
            ),
        );
        let state = workspace.directory.join("state");
        std::fs::create_dir_all(&state).expect("create state");
        let env = env_with(
            &workspace.directory,
            &[("FAKE_STATE", &state.display().to_string())],
        );
        let outcome = wrapper_outcome(
            &WrapperArgs {
                role: Some("planner".to_string()),
                ..WrapperArgs::default()
            },
            &env,
        );
        assert_eq!(outcome.exit, EXIT_OK, "stderr: {}", outcome.stderr);
        assert_eq!(
            outcome.stdout,
            "{\n  \"status\": \"pass\",\n  \"summary\": \"done\"\n}\n"
        );
        let request = std::fs::read_to_string(state.join("request")).expect("read request");
        assert_eq!(
            request,
            format!(
                "{{\"role\": \"planner\", \"phase\": null, \"target\": \"\", \"plan_file\": \"\", \"workspace\": \"{}\"}}",
                workspace.directory.display()
            )
        );
        assert_eq!(
            std::fs::read_to_string(state.join("stdin")).expect("read stdin"),
            request
        );
        assert_eq!(
            std::fs::read_to_string(state.join("role")).expect("read role"),
            "planner"
        );
    }

    #[cfg(unix)]
    #[test]
    fn wrapper_reads_plan_file_and_reports_external_failure() {
        let workspace = Workspace::new("plan");
        let plan = workspace.write("plan.txt", "## Plan\n");
        let agent = workspace.write(
            "tools/agent",
            "#!/usr/bin/env bash\nset -u\nprintf '%s' \"$CRAFTY_REQUEST_JSON\" > \"$FAKE_STATE/request\"\nprintf 'boom\\n' >&2\nexit 3\n",
        );
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&agent).expect("stat agent").permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&agent, permissions).expect("chmod agent");
        }
        workspace.write(
            ".crafty.json",
            &format!(
                "{{\"agent_runtime\": {{\"command\": \"{}\"}}}}",
                agent.display()
            ),
        );
        let state = workspace.directory.join("state");
        std::fs::create_dir_all(&state).expect("create state");
        let env = env_with(
            &workspace.directory,
            &[("FAKE_STATE", &state.display().to_string())],
        );
        let outcome = wrapper_outcome(
            &WrapperArgs {
                role: Some("reviewer".to_string()),
                phase: Some("code".to_string()),
                target: "owner/repo#7".to_string(),
                plan_file: plan.display().to_string(),
            },
            &env,
        );
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert!(
            outcome
                .stderr
                .starts_with("agent_runtime: agent runtime exited 3 after "),
            "stderr: {}",
            outcome.stderr
        );
        assert!(outcome.stderr.contains(": boom"));
        let request = std::fs::read_to_string(state.join("request")).expect("read request");
        assert!(request.contains("\"plan\": \"## Plan\\n\""));
        assert!(request.contains("\"phase\": \"code\""));
    }

    #[test]
    fn wrapper_honours_the_command_environment_override() {
        let workspace = Workspace::new("env-command");
        workspace.write(".crafty.json", "{\"agent_runtime\": {}}");
        let env = env_with(
            &workspace.directory,
            &[(
                "CRAFTY_AGENT_COMMAND",
                "printf '%s' '{\"status\": \"pass\", \"summary\": \"env\"}'",
            )],
        );
        let outcome = wrapper_outcome(
            &WrapperArgs {
                role: Some("planner".to_string()),
                ..WrapperArgs::default()
            },
            &env,
        );
        assert_eq!(outcome.exit, EXIT_OK, "stderr: {}", outcome.stderr);
        assert!(outcome.stdout.contains("\"summary\": \"env\""));
    }
}
