//! `provision gitea`: labels, the `CRAFTY_AGENT_APPLY` variable, the optional provider secret and
//! the default-branch protection, through `tea api` with an isolated admin login.
//!
//! The plan/report text is `gitea_provision.py`'s byte for byte (see the divergences in
//! [`crate::provision`]); the transport, the admin validation and the richer protection payload are
//! the 3.0 contract. Dry-run still performs the reads the Python tool performs (existing labels and
//! protections) so the plan reflects the host, and prints `  would <METHOD> <path>` for every write.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::cli::Outcome;
use crate::host;
use crate::provision::args::MergeQueue;
use crate::provision::labels;
use crate::provision::{creds_admin_token, creds_api_key, required_checks, truthy, Plan};
use crate::pyjson::{py_str, quote};
use crate::tea::TeaSession;
use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};

const ADMIN_SOURCES: &str = "\
  use an admin token: GITEA_ADMIN_TOKEN, CRAFTY_GITEA_ADMIN_TOKEN, \
  ~/.config/crafty/gitea-admin-token, or an owner file under ~/.config/gitea/ (mode 600)";

struct Client<'a> {
    session: Option<&'a TeaSession>,
    dry_run: bool,
}

impl Client<'_> {
    /// One `tea api` request; `Ok(None)` is a dry-run write that was not sent.
    fn request(
        &self,
        method: &str,
        path: &str,
        payload: Option<&str>,
        stdout: &mut String,
    ) -> Result<Option<Value>, String> {
        if self.dry_run && method != "GET" {
            stdout.push_str(&format!("  would {method} {path}\n"));
            return Ok(None);
        }
        let mut command = vec![
            "tea".to_string(),
            "api".to_string(),
            "--include".to_string(),
            path.to_string(),
        ];
        if method != "GET" {
            command.push("-X".to_string());
            command.push(method.to_string());
        }
        if let Some(body) = payload {
            command.push("-d".to_string());
            command.push(body.to_string());
        }
        let output = match self.session {
            Some(session) => session.run(&command).map_err(tea_error),
            None => host::run_command(&command).map_err(tea_error),
        }?;
        if let Some(status) = host::tea_http_status(&output.stdout, &output.stderr) {
            if status >= 400 {
                return Err(format!(
                    "{method} {path} -> {}",
                    host::tea_status_error(status, &output.stdout, &output.stderr)
                ));
            }
        }
        if output.code != 0 {
            let message = host::last_output_line(&output.stdout, &output.stderr)
                .unwrap_or_else(|| format!("exit {}", output.code));
            return Err(format!("{method} {path} -> {message}"));
        }
        let text = crate::pyjson::python_strip(&output.stdout).to_string();
        if text.is_empty() {
            return Ok(Some(Value::Object(Default::default())));
        }
        serde_json::from_str::<Value>(&text)
            .map(Some)
            .map_err(|error| {
                format!(
                    "{method} {path} returned invalid JSON: {}",
                    crate::pyjson::python_json_error(&error, &text)
                )
            })
    }

    fn get(&self, path: &str) -> Result<Value, String> {
        let mut ignored = String::new();
        Ok(self
            .request("GET", path, None, &mut ignored)?
            .unwrap_or(Value::Null))
    }
}

fn tea_error(error: host::RunError) -> String {
    match error {
        host::RunError::NotFound(program) => format!("command not found: {program}"),
        host::RunError::Timeout { program, seconds } => {
            format!("command timed out after {seconds}s: {program}")
        }
        host::RunError::Spawn { program, error } => format!("cannot run {program}: {error}"),
    }
}

fn fail(stdout: String, message: &str) -> Outcome {
    Outcome {
        exit: EXIT_FAIL,
        stdout,
        stderr: format!("gitea_provision: {message}\n"),
    }
}

fn blocked(stdout: String, message: &str) -> Outcome {
    Outcome {
        exit: EXIT_USAGE,
        stdout,
        stderr: format!("gitea_provision: {message}\n"),
    }
}

pub(crate) fn run(plan: &Plan) -> Outcome {
    let (session, api_key) = match prepare(plan) {
        Ok(prepared) => prepared,
        Err(outcome) => return outcome,
    };
    apply_with_session(plan, session.as_ref(), api_key.as_deref())
}

/// Apply the Gitea plan with an already-open login; shared with `host-provision`'s in-process
/// apply path (which validates the admin credential itself and passes the token directly).
fn apply_with_session(plan: &Plan, session: Option<&TeaSession>, api_key: Option<&str>) -> Outcome {
    let client = Client {
        session,
        dry_run: plan.dry_run,
    };
    let mut stdout = String::new();
    macro_rules! step {
        ($result:expr) => {
            match $result {
                Ok(value) => value,
                Err(message) => return fail(std::mem::take(&mut stdout), &message),
            }
        };
    }
    if !plan.dry_run {
        if let Err(message) = validate_admin(&client) {
            return blocked(std::mem::take(&mut stdout), &message);
        }
    }
    stdout.push_str(&format!(
        "gitea_provision: {} {}/{} on {}\n",
        if plan.dry_run { "DRY-RUN" } else { "APPLY" },
        plan.owner,
        plan.repo,
        plan.server
    ));
    match &api_key {
        Some(key) => step!(put_provider_secret(&client, plan, key, &mut stdout)),
        None => {
            stdout.push_str("  CRAFTY_AGENT_API_KEY not provided: provider secret left unchanged\n")
        }
    }
    step!(ensure_labels(plan, &client, &mut stdout));
    step!(ensure_variable(&client, plan, &mut stdout));
    step!(ensure_protection(plan, &client, &mut stdout));
    stdout.push_str("gitea_provision: done\n");
    Outcome {
        exit: EXIT_OK,
        stdout,
        stderr: String::new(),
    }
}

/// Resolve the credential, refuse a missing admin token on `--apply`, open the isolated tea login.
fn prepare(plan: &Plan) -> Result<(Option<TeaSession>, Option<String>), Outcome> {
    let resolved = match creds_admin_token(plan) {
        Ok(resolved) => resolved,
        Err(message) => {
            return Err(fail(String::new(), &message));
        }
    };
    if !plan.dry_run && resolved.value.is_none() {
        return Err(blocked(
            String::new(),
            "--apply requires an instance-admin token (GITEA_ADMIN_TOKEN, \
             CRAFTY_GITEA_ADMIN_TOKEN, --token-file, or ~/.config/crafty/gitea-admin-token); \
             credentials are never passed on a command line",
        ));
    }
    if host::which("tea").is_none() {
        return Err(Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: "missing command: tea\n".to_string(),
        });
    }
    let mut session = None;
    if let Some(token) = &resolved.value {
        match TeaSession::open(&plan.server, token) {
            Ok(opened) => session = Some(opened),
            Err(message) => {
                // A bad credential is an authentication failure on --apply (exit 2); the Python
                // dry-run reports the HTTP error as a ProvisionError (exit 1).
                return Err(Outcome {
                    exit: if plan.dry_run { EXIT_FAIL } else { EXIT_USAGE },
                    stdout: String::new(),
                    stderr: format!("gitea_provision: {message}\n"),
                });
            }
        }
    }
    Ok((session, creds_api_key(plan).value))
}

fn validate_admin(client: &Client<'_>) -> Result<(), String> {
    let mut ignored = String::new();
    let payload = client
        .request("GET", "/user", None, &mut ignored)
        .map_err(|message| format!("credential check failed: {message}"))?
        .unwrap_or(Value::Null);
    if !payload.is_object() {
        return Err("credential check failed: /user did not return a user".to_string());
    }
    if truthy(payload.get("is_admin")) {
        Ok(())
    } else {
        Err(format!(
            "the credential is not an instance admin; a non-admin token cannot provision labels, \
             protection and the Actions variable\n{ADMIN_SOURCES}"
        ))
    }
}

fn put_provider_secret(
    client: &Client<'_>,
    plan: &Plan,
    key: &str,
    stdout: &mut String,
) -> Result<(), String> {
    if plan.dry_run {
        stdout.push_str("  would set repo secret CRAFTY_AGENT_API_KEY\n");
        return Ok(());
    }
    let body = format!("{{\"data\": {}}}", quote(key));
    client.request(
        "PUT",
        &format!("/repos/{}/actions/secrets/CRAFTY_AGENT_API_KEY", plan.slug),
        Some(&body),
        stdout,
    )?;
    Ok(())
}

fn label_pages(plan: &Plan, client: &Client<'_>) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for page in 1..=20 {
        let path = format!("/repos/{}/labels?limit=50&page={page}", plan.slug);
        let payload = match client.get(&path) {
            Ok(payload) => payload,
            Err(_) => break,
        };
        let Value::Array(items) = payload else {
            break;
        };
        names.extend(items.iter().filter_map(|item| {
            item.as_object()
                .map(|_| crate::host::json_value_to_str(item.get("name")))
        }));
        if items.len() < 50 {
            break;
        }
    }
    names
}

fn create_label(
    client: &Client<'_>,
    plan: &Plan,
    name: &str,
    color: &str,
    description: &str,
    stdout: &mut String,
) -> Result<(), String> {
    stdout.push_str(&format!("  create label {name}\n"));
    client.request(
        "POST",
        &format!("/repos/{}/labels", plan.slug),
        Some(&labels::label_body(name, color, description)),
        stdout,
    )?;
    Ok(())
}

fn ensure_labels(plan: &Plan, client: &Client<'_>, stdout: &mut String) -> Result<(), String> {
    let existing = label_pages(plan, client);
    // The crate's label manifest is the single source (it also covers a configured custom gate
    // label). This step creates only missing labels; colour/description drift and retired labels are
    // handled by `crafty provision labels`.
    for label in labels::expected_labels(&plan.config, crate::provision::Host::Gitea) {
        if existing.contains(&label.name) {
            continue;
        }
        create_label(
            client,
            plan,
            &label.name,
            &label.color,
            &label.description,
            stdout,
        )?;
    }
    Ok(())
}

fn ensure_variable(client: &Client<'_>, plan: &Plan, stdout: &mut String) -> Result<(), String> {
    if plan.dry_run {
        stdout.push_str("  would set repo variable CRAFTY_AGENT_APPLY=true\n");
        return Ok(());
    }
    let path = format!("/repos/{}/actions/variables/CRAFTY_AGENT_APPLY", plan.slug);
    let body = "{\"value\": \"true\"}";
    // Gitea updates with PUT and creates with POST; a 404 on PUT means "create", which the host CLI
    // cannot distinguish from another failure, so the create attempt is the fallback (documented).
    if client.request("PUT", &path, Some(body), stdout).is_err() {
        client.request("POST", &path, Some(body), stdout)?;
    }
    Ok(())
}

fn rule_name(rule: &Value) -> String {
    for field in ["branch_name", "rule_name"] {
        let value = rule.get(field);
        if truthy(value) {
            return py_str(value.expect("checked above"));
        }
    }
    String::new()
}

fn ensure_protection(plan: &Plan, client: &Client<'_>, stdout: &mut String) -> Result<(), String> {
    let path = format!("/repos/{}/branch_protections", plan.slug);
    let mut current: Option<Value> = None;
    if let Ok(Value::Array(rules)) = client.get(&path) {
        for rule in rules {
            if rule_name(&rule) == plan.branch {
                current = Some(rule);
                break;
            }
        }
    }
    let mut queue = false;
    if plan.merge_queue == MergeQueue::On {
        if plan.dry_run {
            stdout.push_str(
                "  merge queue: opt-in; applied on --apply when GET /api/v1/version >= 29.0.0 \
                 (owner/PAT exception)\n",
            );
        } else if queue_supported(client) {
            queue = true;
            stdout.push_str(
                "  merge queue: supported by this instance (Gitea >= 29.0.0); enabling it\n",
            );
        } else {
            stdout.push_str(
                "  merge queue skipped: GET /api/v1/version is below 29.0.0 or unreadable\n",
            );
        }
    }
    let contexts = labels::protection_contexts(&required_checks(&plan.config));
    let body = labels::gitea_payload(
        &plan.branch,
        crate::provision::codeowners_present(plan.host),
        &contexts,
        queue,
    );
    match current {
        None => {
            stdout.push_str(&format!(
                "  create branch protection for {} with {} required checks\n",
                plan.branch,
                contexts.len()
            ));
            client.request("POST", &path, Some(&body), stdout)?;
        }
        Some(rule) => {
            let rule = rule_name(&rule);
            stdout.push_str(&format!(
                "  refresh branch protection for {}\n",
                plan.branch
            ));
            let encoded = quote_path_segment(&rule);
            client.request("PATCH", &format!("{path}/{encoded}"), Some(&body), stdout)?;
        }
    }
    Ok(())
}

/// The merge queue exists from Gitea 29.0.0; an unreadable version is treated as unsupported.
fn queue_supported(client: &Client<'_>) -> bool {
    let Ok(payload) = client.get("/version") else {
        return false;
    };
    let version = payload
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or_default();
    version_at_least(version, (29, 0, 0))
}

/// `re.match(r"(\d+)\.(\d+)\.(\d+)")` and `tuple(map(int, groups)) >= (29, 0, 0)`.
fn version_at_least(version: &str, minimum: (u64, u64, u64)) -> bool {
    let mut pieces = version.split('.');
    let mut numbers = Vec::new();
    for _ in 0..3 {
        let Some(piece) = pieces.next() else {
            return false;
        };
        let digits: String = piece.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return false;
        }
        match digits.parse::<u64>() {
            Ok(number) => numbers.push(number),
            Err(_) => return false,
        }
    }
    (numbers[0], numbers[1], numbers[2]) >= minimum
}

/// Python `urllib.parse.quote(value)` with the default `safe='/'`.
fn quote_path_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'~' | b'/');
        if safe {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The outcome of one in-process apply, in the shape `host-provision` reports.
pub(crate) struct ApplyResult {
    pub exit: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Apply the Gitea plan for `host-provision` (the Python helper ran `tools/gitea_provision.py
/// --apply` as a subprocess; the Rust helper is the same code path, in process).
pub(crate) fn apply_with_token(
    config_path: &std::path::Path,
    server: &str,
    token: &str,
    api_key: Option<&str>,
) -> Result<ApplyResult, String> {
    let config = crate::cli::load_json(config_path)?;
    let plan = plan_from_config(&config, server)?;
    let session = TeaSession::open(server, token)?;
    let outcome = apply_with_session(&plan, Some(&session), api_key);
    Ok(ApplyResult {
        exit: outcome.exit,
        stdout: outcome.stdout,
        stderr: outcome.stderr,
    })
}

/// Build the Gitea plan from a loaded config (the `provision gitea` derivation without the CLI).
fn plan_from_config(config: &Value, server: &str) -> Result<Plan, String> {
    let url = crate::provision::nested_string(config, &["hosting", "url"]);
    let parts = crate::urls::path_segments(url.trim_end_matches('/'));
    if parts.len() < 2 {
        return Err("hosting.url must be https://host/owner/repo".to_string());
    }
    let owner = parts[parts.len() - 2].clone();
    let repo = parts[parts.len() - 1].clone();
    let branch = {
        let branch = crate::provision::nested_string(config, &["hosting", "default_branch"]);
        if branch.is_empty() {
            "main".to_string()
        } else {
            branch
        }
    };
    let gate_label =
        crate::provision::nested_string(config, &["hosting", "gate_labels", "full_ci"]);
    Ok(Plan {
        host: crate::provision::Host::Gitea,
        config: config.clone(),
        owner: owner.clone(),
        repo: repo.clone(),
        slug: format!("{owner}/{repo}"),
        branch,
        gate_label,
        dry_run: false,
        merge_queue: MergeQueue::Auto,
        server: server.to_string(),
        env: crate::cli::Env::new(),
        home: std::path::PathBuf::new(),
        token_file: None,
        api_key_file: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_probe_matches_the_script_regex() {
        assert!(version_at_least("1.22.0+rc1", (1, 22, 0)));
        assert!(version_at_least("29.0.0", (29, 0, 0)));
        assert!(version_at_least("30.1.2", (29, 0, 0)));
        assert!(!version_at_least("28.4.0", (29, 0, 0)));
        assert!(!version_at_least("", (29, 0, 0)));
        assert!(!version_at_least("dev", (29, 0, 0)));
        assert!(!version_at_least("29", (29, 0, 0)));
        assert!(!version_at_least("29.x.0", (29, 0, 0)));
    }

    #[test]
    fn url_path_quoting_matches_urllib_quote() {
        assert_eq!(quote_path_segment("main"), "main");
        assert_eq!(quote_path_segment("release/1.0"), "release/1.0");
        assert_eq!(quote_path_segment("a b"), "a%20b");
        assert_eq!(quote_path_segment("中文"), "%E4%B8%AD%E6%96%87");
    }

    #[test]
    fn rule_name_prefers_branch_name_like_python() {
        assert_eq!(
            rule_name(&serde_json::json!({"branch_name": "main", "rule_name": "x"})),
            "main"
        );
        assert_eq!(
            rule_name(&serde_json::json!({"branch_name": "", "rule_name": "x"})),
            "x"
        );
        assert_eq!(rule_name(&serde_json::json!({})), "");
    }
}
