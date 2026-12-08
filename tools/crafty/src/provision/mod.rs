//! `crafty provision [github|gitea]` — provision the framework's host side once, idempotently.
//!
//! This is the Phase E1 port of two baselines: `crafty/templates/tools/apply-protection.sh`
//! (labels + branch protection/ruleset + verify checklist, dry-run by default) and
//! `crafty/templates/tools/gitea_provision.py` (Gitea labels, branch protection with
//! `required_approvals=0`, the `CRAFTY_AGENT_APPLY` Actions variable and the optional provider
//! secret). The two hosts keep their baseline report formats:
//!
//! - `provision github` prints and executes the `apply-protection.sh` plan: host/repository/branch/
//!   gate label/mode, the `gh label create` lines from `.github/labels.md`, the ruleset payload, the
//!   merge-queue decision and the `1/3 … 3/3 verify` apply sequence. Every write is a `gh api`
//!   subprocess, so a `gh` login (or `GH_TOKEN`) is the credential; `gh auth status` must pass
//!   before any write.
//! - `provision gitea` prints and executes the `gitea_provision.py` plan: `DRY-RUN|APPLY
//!   owner/repo on server`, the provider-secret line, label creation, the `CRAFTY_AGENT_APPLY`
//!   variable and one branch-protection rule. Every API call is a `tea api` subprocess with the
//!   isolated login from [`crate::tea`]; `--apply` requires an instance-admin credential from the
//!   environment or an owner credential file (`~/.config/`, mode 600) and validates `is_admin`
//!   before writing. The token is never printed and never reaches an argv.
//!
//! Both modes are dry-run by default (`--apply` writes), idempotent (labels are matched by name,
//! protections are refreshed in place), exit `0` when the plan is printed or the writes succeed,
//! `1` for a configuration error or a rejected repository, and `2` for a missing credential/tool or
//! an authentication/API failure (Gitea API write failures exit `1`, mirroring
//! `gitea_provision.py::ProvisionError`).
//!
//! ## Known divergences from the baselines (documented, not silent)
//!
//! - **One CLI for two tools.** `apply-protection.sh` takes `--host`; `gitea_provision.py` is the
//!   Gitea tool by definition. The port selects the host from `hosting.kind` and accepts the same
//!   value as a positional argument or `--host` (mismatch refused with the script's wording).
//!   `gitea_provision.py`'s `--admin-token VALUE` and `--api-key VALUE` flags are gone: a token is
//!   only read from the environment or an owner file (`--token-file`/`--api-key-file` name files).
//! - **Gitea labels are a superset.** `gitea_provision.py` provisions 18 labels; the port's single
//!   table (`.gitea/labels.sh`'s rows included) has 21, adding `approved-for-ci`, `dependencies`
//!   and `chore` so the 3.0 tree needs no `.gitea/labels.sh`. `provision gitea` therefore creates
//!   those three when they are absent; the differential harness pre-seeds them so the shared
//!   output stays byte-identical. A configured `hosting.gate_labels.full_ci` that is not in the
//!   table is appended with the maintainer-gate color.
//! - **Gitea protection payload is a superset.** `gitea_provision.py` writes eight fields; the port
//!   writes the richer `apply-protection.sh::gitea_payload` field set (deletion disabled, priority,
//!   whitellists, codeowner reviews, merge-queue opt-in), which contains every field the Python
//!   baseline writes and verifies with the same value. `status_check_contexts` comes from
//!   `workflow.required_checks` through the canonical mapper instead of the script's hardcoded
//!   single context.
//! - **Gitea transport is `tea api`.** The Python tool uses `urllib`; the ADR mandates host CLI
//!   subprocesses. Consequences: a `tea` binary is required even for a dry-run (`missing command:
//!   tea`, exit 2 — the Python tool would report a `URLError`, exit 1), a dry-run logs in with the
//!   resolved admin token when one exists (Python sends the token per request), `--apply`
//!   validates `is_admin` (Python relies on the server rejecting writes), and a failed
//!   `PUT …/actions/variables` is retried as `POST` rather than distinguishing 404 by status code.
//!   The dry-run/apply plan text is the Python tool's byte for byte.
//! - **GitHub writes/filters.** The script renders a temp payload file and passes `--input FILE`;
//!   the port feeds the same payload on stdin (`--input -`, already the crate's host pattern), so
//!   the payload bytes are identical and no temp file is written. The script asks `gh api --jq`
//!   for the owner type, the ruleset id and the verify listing; the port requests plain JSON and
//!   filters it in Rust (no `jq` dependency) and renders the same output. `gh label create` lines
//!   are tokenized, not `eval`ed: a line containing a shell expansion is refused (exit 2) instead
//!   of executed. Required status contexts come from `workflow.required_checks` (default `ci`,
//!   which makes the shipped payload identical).
//! - **GitHub provisions no secret/variable.** `apply-protection.sh` writes labels and the ruleset
//!   only; the optional provider secret and the `CRAFTY_AGENT_APPLY` variable are Gitea-side steps
//!   of `gitea_provision.py`. The port mirrors that split (GitHub owners set
//!   `gh secret set CRAFTY_AGENT_API_KEY` / `gh variable set CRAFTY_AGENT_APPLY` themselves).
//! - **Config errors** use `apply-protection.sh` wording for both hosts (`config not found: …
//!   (run from the repository root)`) because the host is unknown before the file is read.
//! - `--slug` is honoured for Gitea too (the baseline only reads `hosting.url`).
//! - The Gitea merge queue stays **off** by default (`Auto`), like the baseline; `--merge-queue`
//!   opts in, probed with `tea api /version` on apply, `--no-merge-queue` disables the GitHub
//!   Organization queue too. Merge-queue messages follow `apply-protection.sh` wording.
//! - Errors are reported on stderr as `gitea_provision: …` / a bare script-style message, matching
//!   the respective baseline; the exit code is the contract.
//! - The port does not check for `python3` (the baselines' helper interpreter); no interpreter is
//!   needed.

mod args;
pub(crate) mod gitea;
mod github;
pub(crate) mod labels;
pub(crate) mod lifecycle;

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::cli::{self, emit, usage_exit, Outcome};
use crate::creds;
use crate::EXIT_FAIL;

pub(crate) use args::MergeQueue;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Host {
    Github,
    Gitea,
}

impl Host {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Host::Github => "github",
            Host::Gitea => "gitea",
        }
    }
}

/// Everything the host modules need after configuration resolution.
pub(crate) struct Plan {
    pub host: Host,
    pub config: Value,
    pub owner: String,
    pub repo: String,
    pub slug: String,
    pub branch: String,
    pub gate_label: String,
    pub dry_run: bool,
    pub merge_queue: MergeQueue,
    pub server: String,
    pub env: cli::Env,
    pub home: PathBuf,
    pub token_file: Option<String>,
    pub api_key_file: Option<String>,
}

/// Run the subcommand, print its output, return the process exit code.
pub fn command(arguments: &[String]) -> i32 {
    // `provision labels` is a namespaced subcommand; it has its own argument surface and host
    // credential flow and never reuses the positional host of `provision github|gitea`.
    if arguments.first().map(String::as_str) == Some("labels") {
        return lifecycle::command(&arguments[1..]);
    }
    match execute(arguments) {
        Ok(outcome) => emit(&outcome),
        Err(message) => usage_exit(&message),
    }
}

fn failure(message: &str, exit: i32, stdout: String) -> Outcome {
    Outcome {
        exit,
        stdout,
        stderr: format!("{message}\n"),
    }
}

fn gitea_failure(message: &str) -> Outcome {
    failure(
        &format!("gitea_provision: {message}"),
        EXIT_FAIL,
        String::new(),
    )
}

fn gitea_blocked(message: &str) -> Outcome {
    failure(
        &format!("gitea_provision: {message}"),
        crate::EXIT_USAGE,
        String::new(),
    )
}

/// Python truthiness for the configuration fields the baselines test with `if value:`.
pub(crate) fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(boolean)) => *boolean,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|value| value != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

fn object_field<'a>(value: Option<&'a Value>, field: &str) -> Option<&'a Value> {
    value?.as_object()?.get(field)
}

pub(crate) fn nested_string(config: &Value, path: &[&str]) -> String {
    let mut current = Some(config);
    for key in path {
        current = object_field(current, key);
    }
    cli::config_string(current)
}

/// Parse a `owner/name` slug into its two components (last two segments, like the baselines).
fn slug_parts(slug: &str) -> (String, String) {
    let parts: Vec<&str> = slug.split('/').filter(|part| !part.is_empty()).collect();
    if parts.len() >= 2 {
        (
            parts[parts.len() - 2].to_string(),
            parts[parts.len() - 1].to_string(),
        )
    } else {
        (slug.to_string(), String::new())
    }
}

fn execute(arguments: &[String]) -> std::result::Result<Outcome, String> {
    let args = args::parse(arguments)?;
    if args.help {
        return Ok(Outcome::ok(PROVISION_USAGE.to_string()));
    }
    let env = cli::process_env();
    let home = cli::home_dir(&env).unwrap_or_else(|| PathBuf::from(""));
    let config_path = args.config.clone();
    if !config_path.exists() {
        return Ok(failure(
            &format!(
                "config not found: {} (run from the repository root)",
                config_path.display()
            ),
            EXIT_FAIL,
            String::new(),
        ));
    }
    let config = match cli::load_json(&config_path) {
        Ok(value) => value,
        Err(message) => return Ok(failure(&message, EXIT_FAIL, String::new())),
    };
    if !config.is_object() {
        return Ok(failure(
            &format!("{} is not a JSON object", config_path.display()),
            EXIT_FAIL,
            String::new(),
        ));
    }
    let hosting = config.get("hosting");
    let kind_raw = cli::config_string(object_field(hosting, "kind"));
    if kind_raw.is_empty() {
        return Ok(failure(
            &format!("hosting.kind is missing from {}", config_path.display()),
            EXIT_FAIL,
            String::new(),
        ));
    }
    let kind = kind_raw.to_lowercase();
    let host = match kind.as_str() {
        "github" => Host::Github,
        "gitea" => Host::Gitea,
        other => {
            return Ok(failure(
                &format!("hosting.kind must be github or gitea, got: {other}"),
                EXIT_FAIL,
                String::new(),
            ));
        }
    };
    if let Some(requested) = &args.host {
        if requested != host.as_str() {
            return Ok(failure(
                &format!(
                    "--host {requested} conflicts with .crafty.json hosting.kind {}",
                    host.as_str()
                ),
                EXIT_FAIL,
                String::new(),
            ));
        }
    }
    // Gitea mode mirrors `gitea_provision.py`'s configuration contract.
    if host == Host::Gitea {
        let workflow = config.get("workflow");
        if !truthy(object_field(workflow, "enabled")) {
            return Ok(gitea_failure(
                "workflow.enabled is false: enable the default 2.0 pack before provisioning",
            ));
        }
        let actors = truthy(object_field(workflow, "actors"));
        let role_secrets = truthy(object_field(config.get("agent_runtime"), "role_secrets"));
        if actors || role_secrets {
            return Ok(gitea_failure(
                "remove workflow.actors and agent_runtime.role_secrets first: \
                 crafty 2.19.0 uses the built-in Actions token for every role",
            ));
        }
    }
    let branch = match args
        .branch
        .clone()
        .filter(|branch| !branch.is_empty())
        .or_else(|| {
            let default = nested_string(&config, &["hosting", "default_branch"]);
            (!default.is_empty()).then_some(default)
        }) {
        Some(branch) => branch,
        None => "main".to_string(),
    };
    let url = nested_string(&config, &["hosting", "url"]);
    let slug = match resolve_slug(host, &url, args.slug.as_deref()) {
        Ok(slug) => slug,
        Err(message) => return Ok(failure(&message, EXIT_FAIL, String::new())),
    };
    let gate_label = nested_string(&config, &["hosting", "gate_labels", "full_ci"]);
    if host == Host::Github && gate_label.is_empty() {
        return Ok(failure(
            &format!(
                "hosting.gate_labels.full_ci is missing from {}",
                config_path.display()
            ),
            EXIT_FAIL,
            String::new(),
        ));
    }
    let server = match &args.server {
        Some(server) => server.clone(),
        None => env.get("GITEA_SERVER").cloned().unwrap_or_default(),
    };
    if host == Host::Gitea && server.is_empty() {
        return Ok(gitea_blocked("--server or GITEA_SERVER is required"));
    }
    let (owner, repo) = slug_parts(&slug);
    let plan = Plan {
        host,
        config,
        owner,
        repo,
        slug,
        branch,
        gate_label,
        dry_run: !args.apply,
        merge_queue: args.merge_queue,
        server,
        env,
        home,
        token_file: args.token_file.clone(),
        api_key_file: args.api_key_file.clone(),
    };
    Ok(match host {
        Host::Github => github::run(&plan),
        Host::Gitea => gitea::run(&plan),
    })
}

/// Resolve `owner/name` from `hosting.url` (or `--slug`), refusing a GitHub config/origin
/// mismatch. Shared by `provision` and `provision labels`.
pub(crate) fn resolve_slug(
    host: Host,
    url: &str,
    explicit: Option<&str>,
) -> std::result::Result<String, String> {
    if let Some(slug) = explicit {
        if !slug.contains('/') {
            return Err("--slug must be owner/repo".to_string());
        }
        return Ok(slug.to_string());
    }
    let parts = crate::urls::path_segments(url.trim_end_matches('/'));
    if parts.len() < 2 {
        return Err("hosting.url must be https://host/owner/repo".to_string());
    }
    let config_slug = format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1]);
    if host == Host::Github {
        if let Some(remote_slug) = git_origin_slug() {
            if remote_slug != config_slug {
                return Err(format!(
                    "hosting.url names {config_slug} but origin is {remote_slug}; refusing (use --slug to override)"
                ));
            }
        }
    }
    Ok(config_slug)
}

/// `apply-protection.sh`'s remote-slug comparison: strip `.git`, keep the last two segments.
fn git_origin_slug() -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("remote")
        .arg("get-url")
        .arg("origin")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&output.stdout).to_string();
    let mut text = crate::pyjson::python_strip(&raw).to_string();
    if let Some(stripped) = text.strip_suffix(".git") {
        text = stripped.to_string();
    }
    let text = text.trim_end_matches('/');
    let parts: Vec<&str> = text.split('/').filter(|part| !part.is_empty()).collect();
    if parts.len() >= 2 {
        Some(format!(
            "{}/{}",
            parts[parts.len() - 2],
            parts[parts.len() - 1]
        ))
    } else {
        None
    }
}

const PROVISION_USAGE: &str = "\
usage: crafty provision [github|gitea] [options]

Provision the framework's host side (labels, default-branch protection, CRAFTY_AGENT_APPLY and an
optional provider secret). Dry-run by default; --apply writes and needs an admin credential.

options:
  --config PATH          .crafty.json path (default .crafty.json)
  --host github|gitea    same as the positional host; must match .crafty.json hosting.kind
  --slug OWNER/REPO      override the repository derived from hosting.url
  --branch NAME          default-branch name (default hosting.default_branch or main)
  --apply                write (needs gh auth, or an instance-admin token for Gitea)
  --dry-run              print the plan only (default; conflicts with --apply)
  --merge-queue          opt in to the merge queue (GitHub Org / Gitea >= 29.0.0)
  --no-merge-queue       never use the merge queue
  --server URL           Gitea server (default GITEA_SERVER)
  --token-file PATH      owner credential file with the admin token (mode 600)
  --api-key-file PATH    owner credential file with the provider secret (mode 600)
  -h, --help             this help

Admin token sources (never printed): GITEA_ADMIN_TOKEN or CRAFTY_GITEA_ADMIN_TOKEN,
CRAFTY_GITEA_ADMIN_TOKEN_FILE, ~/.config/crafty/gitea-admin-token, ~/.config/gitea/*.env whose
GITEA_SERVER matches hosting.url. Provider secret: CRAFTY_AGENT_API_KEY or
~/.config/crafty/gitea-agent-api-key.
";

/// Helpers shared with `host-provision` (the read-only verifier and the apply path).
pub(crate) fn creds_admin_token(plan: &Plan) -> std::result::Result<creds::Resolved, String> {
    creds::resolve_admin_token(
        &plan.config,
        &plan.env,
        &plan.home,
        plan.token_file.as_deref(),
    )
}

pub(crate) fn creds_api_key(plan: &Plan) -> creds::Resolved {
    creds::resolve_api_key(&plan.env, &plan.home, plan.api_key_file.as_deref())
}

/// `workflow.required_checks` as strings, mirroring the Python `[str(item) for item in (... or [])]`
/// (a missing value is empty; a string iterates its characters like Python does).
pub(crate) fn required_checks(config: &Value) -> Vec<String> {
    let Some(workflow) = config.get("workflow").and_then(Value::as_object) else {
        return Vec::new();
    };
    match workflow.get("required_checks") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().map(crate::pyjson::py_str).collect(),
        Some(Value::String(text)) => text
            .chars()
            .map(|character| character.to_string())
            .collect(),
        Some(Value::Object(map)) => map.keys().cloned().collect(),
        Some(other) => vec![crate::pyjson::py_str(other)],
    }
}

/// The CODEOWNERS files `apply-protection.sh` probes, relative to the repository root.
pub(crate) fn codeowners_present(host: Host) -> bool {
    let path = match host {
        Host::Github => Path::new(".github").join("CODEOWNERS"),
        Host::Gitea => Path::new(".gitea").join("CODEOWNERS"),
    };
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Value {
        serde_json::json!({
            "hosting": {
                "kind": "gitea",
                "url": "https://gitea.example.invalid/acme/demo",
                "default_branch": "main",
                "gate_labels": {"full_ci": "gate:heavy"}
            },
            "workflow": {"enabled": true, "required_checks": ["ci"]}
        })
    }

    #[test]
    fn truthiness_matches_python() {
        assert!(!truthy(None));
        assert!(!truthy(Some(&Value::Null)));
        assert!(!truthy(Some(&Value::Bool(false))));
        assert!(truthy(Some(&Value::Bool(true))));
        assert!(!truthy(Some(&Value::from(0))));
        assert!(!truthy(Some(&Value::from(""))));
        assert!(!truthy(Some(&serde_json::json!([]))));
        assert!(!truthy(Some(&serde_json::json!({}))));
        assert!(truthy(Some(&Value::from("x"))));
    }

    #[test]
    fn nested_reads_match_python_get_chains() {
        let config = config();
        assert_eq!(
            nested_string(&config, &["hosting", "url"]),
            "https://gitea.example.invalid/acme/demo"
        );
        assert_eq!(
            nested_string(&config, &["hosting", "gate_labels", "full_ci"]),
            "gate:heavy"
        );
        assert_eq!(nested_string(&config, &["missing", "path"]), "");
    }

    #[test]
    fn slug_parts_uses_the_last_two_segments() {
        assert_eq!(
            slug_parts("acme/demo"),
            ("acme".to_string(), "demo".to_string())
        );
        assert_eq!(
            slug_parts("group/acme/demo"),
            ("acme".to_string(), "demo".to_string())
        );
        assert_eq!(slug_parts("demo"), ("demo".to_string(), String::new()));
    }

    #[test]
    fn git_origin_slug_processing_matches_the_script() {
        // The script strips one trailing `.git`, then the last two slash-separated segments win.
        for (raw, expected) in [
            ("https://host/acme/demo\n", Some("acme/demo")),
            ("https://host/acme/demo.git\n", Some("acme/demo")),
            ("https://host/acme/demo/\n", Some("acme/demo")),
            ("git@host:acme/demo.git\n", Some("git@host:acme/demo")),
            ("hostname\n", None),
        ] {
            let mut text = crate::pyjson::python_strip(raw).to_string();
            if let Some(stripped) = text.strip_suffix(".git") {
                text = stripped.to_string();
            }
            let text = text.trim_end_matches('/');
            let parts: Vec<&str> = text.split('/').filter(|part| !part.is_empty()).collect();
            let actual = if parts.len() >= 2 {
                Some(format!(
                    "{}/{}",
                    parts[parts.len() - 2],
                    parts[parts.len() - 1]
                ))
            } else {
                None
            };
            assert_eq!(actual.as_deref(), expected, "input {raw:?}");
        }
    }
}
