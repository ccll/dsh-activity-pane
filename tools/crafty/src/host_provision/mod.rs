//! `crafty host-provision` — verify a Gitea host read-only and provision it on drift.
//!
//! The Phase E1 port of the skill-side `crafty/scripts/host_provision.py`. `/crafty` calls it after
//! it has written the host files; it:
//!
//! 1. reads `<root>/.crafty.json`; only a Gitea host with `workflow.enabled=true` is provisioned;
//! 2. resolves an instance-admin token from the environment or an owner credential file under
//!    `~/.config/` ([`crate::creds`]; a repository file is never a credential source), refuses a
//!    non-admin token, and never prints the token;
//! 3. verifies the host read-only ([`verify`]): the label table, default-branch protection (required
//!    contexts, `required_approvals=0`, direct push and force-push disabled) and the
//!    `CRAFTY_AGENT_APPLY` variable;
//! 4. applies the provisioning only on drift, on an unverified first provision, or with an explicit
//!    `--apply`; then verifies again and records `workflow.provisioned = true`;
//! 5. prints the plan/report and, without a credential, the owner fallback (exit 2) leaving
//!    `provisioned` false.
//!
//! Exit codes are the baseline's: `0` provisioned / no drift, `1` a write or verification failed
//! (or `--check` found drift), `2` an owner-side input is missing (no credential, not an instance
//! admin, or the workflow pack is disabled).
//!
//! ## Known divergences from the Python baseline (documented, not silent)
//!
//! - **In-process apply.** The Python helper runs `tools/gitea_provision.py --apply` as a
//!   subprocess and imports that file's label table. The Rust helper has the label table and apply
//!   path compiled in ([`crate::provision::gitea`]): it does not need `tools/gitea_provision.py`
//!   (which 3.0 deletes), does not check for it, and its apply output is the same plan text the tool
//!   printed (the Python helper prefixed each line with two spaces) — one print line differs:
//!   `host_provision: applying provision --apply` instead of `… applying tools/gitea_provision.py
//!   --apply`.
//! - **No "unverified" blind spots.** The Python helper imports the project's label table and
//!   context mapper and reports "unverified" when that copy is missing/broken; the port's embedded
//!   table is authoritative, so only drift can trigger a first provision. The report format keeps
//!   the `unverified:` line for the blind spots that remain possible (none today).
//! - **Reads use `tea api`.** Python uses `urllib` with the admin token per request. The port uses
//!   the isolated `tea` login ([`crate::tea`]) — one extra `tea logins add` call, a `tea` binary
//!   requirement, and a `GET /user` admin validation before the report (Python does the same
//!   `GET /api/v1/user`). A failed read is reported like the baseline's 404 handling; a 403 on the
//!   variables endpoint is a finding here instead of "unverified".
//! - **Textual flag edit.** `record_provisioned` edits only the `workflow.provisioned` token and
//!   preserves the owner's formatting (Python re-dumps the whole file with `indent=2`). The parsed
//!   document is identical.
//! - Error prefixes stay `host_provision:`; the `tea`/JSON wording inside a message can differ from
//!   `urllib`'s (`GET /user -> …` versus `GET /api/v1/user -> <code>`).
//! - `--self-test` is ported assertion for assertion (42 assertions, same final line), with the
//!   in-process fakes replacing the Python monkeypatches; the project-tool import checks are gone
//!   with the tool itself.

pub(crate) mod json_edit;
mod self_test;
pub(crate) mod verify;

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::cli::{self, usage_exit, Env};
use crate::creds;
use crate::pyjson::{python_isspace, python_os_error, python_strip};
use crate::tea::TeaSession;
use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};
use verify::{GiteaApi, VerifyReport};

/// The three invocation modes (`--check`, default auto, `--apply`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Check,
    Auto,
    Apply,
}

impl Mode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Mode::Check => "check",
            Mode::Auto => "auto",
            Mode::Apply => "apply",
        }
    }
}

/// One apply run's captured result (what `subprocess.run` returned in the baseline).
#[derive(Debug, Clone, Default)]
pub(crate) struct ApplyRun {
    pub exit: i32,
    pub stdout: String,
    pub stderr: String,
}

/// The host operations the flow needs, so the self-test can substitute fakes exactly like the
/// Python self-test replaced `validate_admin`/`verify_host`/`run_tool`.
pub(crate) trait HostOps {
    fn validate_admin(&self) -> Result<bool, String>;
    fn verify(&self, config: &Value) -> Result<VerifyReport, String>;
    fn apply(&self, config_path: &Path, api_key: Option<&str>) -> Result<ApplyRun, String>;
}

pub(crate) type Factory<'a> = dyn Fn(&str, &str) -> Result<Box<dyn HostOps + 'a>, String> + 'a;

// --------------------------------------------------------------------------- CLI

#[derive(Debug, Default)]
struct Args {
    root: PathBuf,
    config: Option<PathBuf>,
    admin_token_file: Option<String>,
    api_key_file: Option<String>,
    check: bool,
    apply: bool,
    self_test: bool,
    help: bool,
}

const USAGE: &str = "\
usage: crafty host-provision [--root DIR] [--config PATH] [--check|--apply] [--self-test]

Verify a Gitea host read-only and provision labels, branch protection and CRAFTY_AGENT_APPLY only on
drift, on a first unverified provision, or with --apply; record workflow.provisioned=true.

options:
  --root DIR               project root holding .crafty.json (default .)
  --config PATH            .crafty.json path (default <root>/.crafty.json)
  --admin-token-file PATH  owner credential file with the instance-admin token (mode 600)
  --api-key-file PATH      owner credential file with the provider secret (mode 600)
  --check                  read-only drift check; never writes and never records provisioned
  --apply                  force a re-provision even when the check is clean
  --self-test              offline fixtures (42 assertions); no network or writes
  -h, --help               this help

Owner credential sources:
    --admin-token-file PATH
    GITEA_ADMIN_TOKEN or CRAFTY_GITEA_ADMIN_TOKEN (environment)
    CRAFTY_GITEA_ADMIN_TOKEN_FILE (environment, a path)
    ~/.config/crafty/gitea-admin-token
    ~/.config/gitea/*.env whose GITEA_SERVER matches the repository URL";

fn parse_arguments(arguments: &[String]) -> Result<Args, String> {
    let mut args = Args {
        root: PathBuf::from("."),
        ..Args::default()
    };
    let mut iter = arguments.iter();
    while let Some(argument) = iter.next() {
        match argument.as_str() {
            "-h" | "--help" => args.help = true,
            "--check" => args.check = true,
            "--apply" => args.apply = true,
            "--self-test" => args.self_test = true,
            "--root" => {
                args.root = PathBuf::from(
                    iter.next()
                        .ok_or_else(|| "--root needs a directory".to_string())?,
                );
            }
            "--config" => {
                args.config = Some(PathBuf::from(
                    iter.next()
                        .ok_or_else(|| "--config needs a path".to_string())?,
                ));
            }
            "--admin-token-file" => {
                args.admin_token_file = Some(
                    iter.next()
                        .ok_or_else(|| "--admin-token-file needs a path".to_string())?
                        .clone(),
                );
            }
            "--api-key-file" => {
                args.api_key_file = Some(
                    iter.next()
                        .ok_or_else(|| "--api-key-file needs a path".to_string())?
                        .clone(),
                );
            }
            other if other.starts_with("--root=") => {
                args.root = PathBuf::from(&other["--root=".len()..]);
            }
            other if other.starts_with("--config=") => {
                args.config = Some(PathBuf::from(&other["--config=".len()..]));
            }
            other if other.starts_with("--admin-token-file=") => {
                args.admin_token_file = Some(other["--admin-token-file=".len()..].to_string());
            }
            other if other.starts_with("--api-key-file=") => {
                args.api_key_file = Some(other["--api-key-file=".len()..].to_string());
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown flag for host-provision: {other}"));
            }
            other => return Err(format!("unexpected argument for host-provision: {other}")),
        }
    }
    Ok(args)
}

pub fn command(arguments: &[String]) -> i32 {
    let args = match parse_arguments(arguments) {
        Ok(args) => args,
        Err(message) => return usage_exit(&message),
    };
    if args.self_test {
        return self_test::run();
    }
    if args.check && args.apply {
        return usage_exit("--check and --apply are mutually exclusive");
    }
    if args.help {
        print!("{USAGE}");
        return EXIT_OK;
    }
    let env = cli::process_env();
    let Some(home) = cli::home_dir(&env) else {
        eprintln!("host_provision: HOME is not set; cannot resolve owner credential files");
        return EXIT_FAIL;
    };
    let root = std::path::absolute(&args.root).unwrap_or_else(|_| args.root.clone());
    let config_path = args
        .config
        .clone()
        .unwrap_or_else(|| root.join(".crafty.json"));
    let mode = if args.check {
        Mode::Check
    } else if args.apply {
        Mode::Apply
    } else {
        Mode::Auto
    };
    let factory = |server: &str, token: &str| -> Result<Box<dyn HostOps>, String> {
        Ok(Box::new(RealHost::new(server, token)?))
    };
    let mut out = String::new();
    let mut err = String::new();
    let code = match provision(
        &config_path,
        mode,
        &env,
        &home,
        args.admin_token_file.as_deref(),
        args.api_key_file.as_deref(),
        &factory,
        &mut out,
        &mut err,
    ) {
        Ok(code) => code,
        Err(message) => {
            err.push_str(&format!("host_provision: {message}\n"));
            EXIT_FAIL
        }
    };
    print!("{out}");
    eprint!("{err}");
    code
}

// --------------------------------------------------------------------------- the flow

fn say(out: &mut String, message: &str) {
    out.push_str(message);
    out.push('\n');
}

fn problem(err: &mut String, message: &str) {
    err.push_str(message);
    err.push('\n');
}

/// Python `str.rstrip()`: strip every trailing whitespace character.
fn rstrip(value: &str) -> &str {
    value.trim_end_matches(python_isspace)
}

/// `host_provision.py::provision`: verify and, when needed, provision one repository.
#[allow(clippy::too_many_arguments)]
pub(crate) fn provision<'a>(
    config_path: &Path,
    mode: Mode,
    env: &Env,
    home: &Path,
    admin_token_file: Option<&str>,
    api_key_file: Option<&str>,
    factory: &Factory<'a>,
    out: &mut String,
    err: &mut String,
) -> Result<i32, String> {
    let config = load_config(config_path)?;
    let hosting = config.get("hosting");
    let kind = cli::config_string(hosting.and_then(|hosting| hosting.get("kind")));
    if kind != "gitea" {
        say(
            out,
            "host_provision: host is not Gitea; nothing to provision",
        );
        return Ok(EXIT_OK);
    }
    let enabled = config
        .get("workflow")
        .and_then(|workflow| workflow.get("enabled"));
    if enabled != Some(&Value::Bool(true)) {
        problem(
            err,
            "host_provision: workflow.enabled is not true; refresh /crafty before provisioning",
        );
        return Ok(EXIT_USAGE);
    }
    let (owner, repo) = repo_slug(&config)?;
    let server = crate::creds::origin_url(&cli::config_string(
        hosting.and_then(|hosting| hosting.get("url")),
    ))?;
    say(
        out,
        &format!(
            "host_provision: mode={} repository={owner}/{repo} host={server}",
            mode.as_str()
        ),
    );
    let resolved = creds::resolve_admin_token(&config, env, home, admin_token_file)?;
    let Some(token) = resolved.value.clone() else {
        for message in &resolved.errors {
            problem(err, &format!("host_provision: {message}"));
        }
        problem(err, "host_provision: no instance admin credential found");
        owner_fallback(out, &server, &owner, &repo);
        return Ok(EXIT_USAGE);
    };
    let ops = match factory(&server, &token) {
        Ok(ops) => ops,
        Err(message) => {
            problem(err, &format!("host_provision: {message}"));
            return Ok(EXIT_USAGE);
        }
    };
    let is_admin = match ops.validate_admin() {
        Ok(is_admin) => is_admin,
        Err(message) => {
            problem(err, &format!("host_provision: {message}"));
            return Ok(EXIT_USAGE);
        }
    };
    if !is_admin {
        problem(
            err,
            "host_provision: the credential is not an instance admin; a non-admin token cannot \
             provision labels, protection and the Actions variable",
        );
        problem(
            err,
            "  use an admin token: GITEA_ADMIN_TOKEN, ~/.config/crafty/gitea-admin-token, or an \
             owner file under ~/.config/gitea/ (mode 600)",
        );
        return Ok(EXIT_USAGE);
    }
    for message in &resolved.errors {
        say(out, &format!("  credential warning: {message}"));
    }
    if let Some(source) = &resolved.source {
        say(
            out,
            &format!("  credential: {source}; instance-admin identity verified"),
        );
    }
    let api_key = creds::resolve_api_key(env, home, api_key_file);
    if let Some(source) = &api_key.source {
        say(out, &format!("  provider secret: supplied by {source}"));
    } else {
        for message in &api_key.errors {
            say(out, &format!("  provider secret: {message}"));
        }
        say(
            out,
            "  provider secret: none supplied; CRAFTY_AGENT_API_KEY is left unchanged",
        );
    }
    let mut report = ops.verify(&config)?;
    for finding in &report.findings {
        say(out, &format!("  drift: {finding}"));
    }
    for item in &report.unverified {
        say(out, &format!("  unverified: {item}"));
    }
    for action in &report.owner_actions {
        say(out, &format!("  OWNER ACTION: {action}"));
    }
    let workflow_provisioned = config
        .get("workflow")
        .and_then(|workflow| workflow.get("provisioned"));
    let provisioned = workflow_provisioned == Some(&Value::Bool(true));
    if mode == Mode::Check {
        if !report.findings.is_empty() {
            say(out, "host_provision: drift found; no write was made");
            return Ok(EXIT_FAIL);
        }
        say(out, "host_provision: no drift");
        if !provisioned {
            say(
                out,
                "  note: workflow.provisioned is false; a normal /crafty run records it after a \
                 clean check",
            );
        }
        return Ok(EXIT_OK);
    }
    let need_apply = mode == Mode::Apply
        || !report.findings.is_empty()
        || (!provisioned && !report.unverified.is_empty());
    if !need_apply {
        if !provisioned {
            if record_provisioned(config_path)? {
                say(
                    out,
                    "host_provision: the host already matches the contract; recorded \
                     workflow.provisioned=true",
                );
            } else {
                say(
                    out,
                    "host_provision: the host already matches the contract; \
                     workflow.provisioned is true",
                );
            }
        } else {
            say(out, "host_provision: no drift; no writes");
        }
        return Ok(EXIT_OK);
    }
    say(out, "host_provision: applying provision --apply");
    let result = ops.apply(config_path, api_key.value.as_deref())?;
    if !result.stdout.is_empty() {
        for line in rstrip(&result.stdout).split('\n') {
            say(out, &format!("  {line}"));
        }
    }
    if !result.stderr.is_empty() {
        for line in rstrip(&result.stderr).split('\n') {
            say(out, &format!("  {line}"));
        }
    }
    if result.exit != 0 {
        problem(
            err,
            &format!(
                "host_provision: provisioning failed (exit {}); workflow.provisioned stays false",
                result.exit
            ),
        );
        return Ok(EXIT_FAIL);
    }
    report = ops.verify(&config)?;
    for finding in &report.findings {
        problem(
            err,
            &format!("host_provision: still drift after apply: {finding}"),
        );
    }
    if !report.findings.is_empty() {
        problem(
            err,
            "host_provision: verification failed; workflow.provisioned stays false",
        );
        return Ok(EXIT_FAIL);
    }
    for item in &report.unverified {
        say(out, &format!("  unverified: {item}"));
    }
    for action in &report.owner_actions {
        say(out, &format!("  OWNER ACTION: {action}"));
    }
    if record_provisioned(config_path)? {
        say(
            out,
            "host_provision: provisioned; recorded workflow.provisioned=true",
        );
    } else {
        say(
            out,
            "host_provision: provisioned; workflow.provisioned was already true",
        );
    }
    Ok(EXIT_OK)
}

/// `host_provision.py::load_config`, plus the not-an-object check.
fn load_config(path: &Path) -> Result<Value, String> {
    let config = cli::load_json(path)?;
    if !config.is_object() {
        return Err(format!("{} is not a JSON object", path.display()));
    }
    Ok(config)
}

/// `host_provision.py::repo_slug`.
fn repo_slug(config: &Value) -> Result<(String, String), String> {
    let url = cli::config_string(config.get("hosting").and_then(|hosting| hosting.get("url")));
    let url = url.trim_end_matches('/');
    let parts = crate::urls::path_segments(url);
    if parts.len() < 2 {
        return Err("hosting.url must be https://host/owner/repo".to_string());
    }
    Ok((
        parts[parts.len() - 2].clone(),
        parts[parts.len() - 1].clone(),
    ))
}

/// `host_provision.py::owner_fallback`, with the 3.0 command instead of the deleted Python tool.
fn owner_fallback(out: &mut String, server: &str, owner: &str, repo: &str) {
    say(out, "  owner fallback (no write was made):");
    say(out, "    credential sources:");
    for line in creds::ADMIN_SOURCES.lines() {
        say(out, &format!("  {line}"));
    }
    say(
        out,
        &format!(
            "    GITEA_SERVER={server} GITEA_ADMIN_TOKEN=<admin token> \
             crafty provision gitea --server {server} --apply"
        ),
    );
    say(
        out,
        &format!(
            "  then set .crafty.json workflow.provisioned=true; /crafty does this automatically \
             when a credential is available ({owner}/{repo})"
        ),
    );
}

/// `host_provision.py::record_provisioned`: set the flag and report whether the file changed.
pub(crate) fn record_provisioned(config_path: &Path) -> Result<bool, String> {
    let text = std::fs::read_to_string(config_path).map_err(|error| {
        format!(
            "cannot read {}: {}",
            config_path.display(),
            python_os_error(&error, &config_path.display().to_string())
        )
    })?;
    let config = load_config(config_path)?;
    let workflow = config.get("workflow");
    if let Some(workflow) = workflow {
        if !workflow.is_object() {
            return Err(
                "cannot record workflow.provisioned: .crafty.json workflow is not an object"
                    .to_string(),
            );
        }
        if workflow.get("provisioned") == Some(&Value::Bool(true)) {
            return Ok(false);
        }
    }
    let updated = match json_edit::set_provisioned(&text)? {
        json_edit::Edit::AlreadyTrue => return Ok(false),
        json_edit::Edit::Changed(updated) => updated,
    };
    std::fs::write(config_path, updated).map_err(|error| {
        format!(
            "cannot write {}: {}",
            config_path.display(),
            python_os_error(&error, &config_path.display().to_string())
        )
    })?;
    Ok(true)
}

// --------------------------------------------------------------------------- real host adapter

/// `tea api` read adapter for the verifier.
struct RealApi<'a> {
    session: &'a TeaSession,
}

impl GiteaApi for RealApi<'_> {
    fn get(&self, path: &str) -> Result<Value, String> {
        let command = vec![
            "tea".to_string(),
            "api".to_string(),
            "--include".to_string(),
            path.to_string(),
        ];
        let output = self
            .session
            .run(&command)
            .map_err(|error| format!("cannot run tea: {error:?}"))?;
        if let Some(status) = crate::host::tea_http_status(&output.stdout, &output.stderr) {
            if status >= 400 {
                return Err(format!(
                    "GET {path} -> {}",
                    crate::host::tea_status_error(status, &output.stdout, &output.stderr)
                ));
            }
        }
        if output.code != 0 {
            let message = crate::host::last_output_line(&output.stdout, &output.stderr)
                .unwrap_or_else(|| format!("exit {}", output.code));
            return Err(format!("GET {path} -> {message}"));
        }
        let text = python_strip(&output.stdout).to_string();
        if text.is_empty() {
            return Ok(Value::Object(Default::default()));
        }
        serde_json::from_str(&text).map_err(|error| {
            format!(
                "GET {path} returned invalid JSON: {}",
                crate::pyjson::python_json_error(&error, &text)
            )
        })
    }
}

/// The real host: an isolated admin `tea` login plus the in-process apply path.
struct RealHost {
    server: String,
    token: String,
    session: TeaSession,
}

impl RealHost {
    fn new(server: &str, token: &str) -> Result<Self, String> {
        let session = TeaSession::open(server, token)?;
        Ok(RealHost {
            server: server.to_string(),
            token: token.to_string(),
            session,
        })
    }
}

impl HostOps for RealHost {
    fn validate_admin(&self) -> Result<bool, String> {
        let api = RealApi {
            session: &self.session,
        };
        let payload = api
            .get("/user")
            .map_err(|message| format!("credential check failed: {message}"))?;
        if !payload.is_object() {
            return Err("credential check failed: /user did not return a user".to_string());
        }
        Ok(crate::provision::truthy(payload.get("is_admin")))
    }

    fn verify(&self, config: &Value) -> Result<VerifyReport, String> {
        let api = RealApi {
            session: &self.session,
        };
        verify::verify_host(config, &api)
    }

    fn apply(&self, config_path: &Path, api_key: Option<&str>) -> Result<ApplyRun, String> {
        let result = crate::provision::gitea::apply_with_token(
            config_path,
            &self.server,
            &self.token,
            api_key,
        )?;
        Ok(ApplyRun {
            exit: result.exit,
            stdout: result.stdout,
            stderr: result.stderr,
        })
    }
}
