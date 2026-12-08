//! The bundled pi adapter behind `crafty runtime pi` (port of `agent_pi_runtime.py`).
//!
//! The wrapper sends the request object on stdin; the adapter builds a role/phase prompt from the
//! issue or PR context (`tea api`), the checked-out HEAD (`git rev-parse`) and the expected plan
//! digest, runs `pi` with the same argument vector and tool set as the Python adapter, parses the
//! assistant text from pi's JSON event stream, and normalizes the result (severity vocabulary,
//! `next_stage`, `plan_sha`/`head_sha`). It never merges or publishes.
//!
//! Command-line contract parity: `pi`/`tea`/`git` are Python's verbatim commands; the `pi` argument
//! vector (`-p --mode json --no-session --thinking low ... --provider ... --model ... --tools ...`
//! plus `--approve` outside dry-run and the prompt as the last argument) is compared in the harness.
//! Error wording matches the Python adapter for the paths the harness exercises; Python traceback
//! paths (request without `role`, non-object request, missing executables other than `pi`, invalid
//! UTF-8) become clean exit-2 errors here (documented in `runtime::mod`).

use serde_json::{Map, Value};

use crate::host::{run_command_with_options, RunError, RunOptions, COMMAND_TIMEOUT};
use crate::protocol::plan_digest;
use crate::pyjson::{py_str, py_truthy, python_json_error, python_strip};
use crate::{EXIT_OK, EXIT_USAGE};

use super::json;
use super::RuntimeEnv;

const READ_TOOLS: &str = "read,ls,grep,find";
const APPLY_TOOLS: &str = "read,ls,grep,find,bash,edit,write";

const SCHEMA_HINT: &str = "Return one JSON object only:
{
  \"status\": \"pass|fail|needs_owner|blocked\",
  \"summary\": \"Markdown, no HTML comments\",
  \"evidence\": [\"commands/results\"],
  \"findings\": [{\"id\":\"C1\",\"severity\":\"blocker\",\"problem\":\"...\",\"required_fix\":\"...\"}],
  \"owner_action\": {\"type\":\"approval|info|decision\",\"question\":\"...\",\"recommendation\":\"...\",\"impact\":\"...\",\"blocking\":\"...\",\"options\":[\"...\"]}
}
Add \"next_stage\": \"planned|ready|verifying|building\" when the role may advance/retreat (planner pass=planned, reviewer plan pass=ready, reviewer plan fail=planned, reviewer code/verifier/implementer pass=verifying, fail=building). For reviewer phase=plan add \"plan_sha\": \"<12 hex>\"; for reviewer phase=code add \"head_sha\": \"<40 hex>\" and \"review\": \"approve|request-changes|comment\"; verifier/integrator return \"head_sha\" but MUST NOT return \"review\"; for implementer add \"risk\": \"low|medium|high\". status=needs_owner REQUIRES a complete \"owner_action\" object: type/question/recommendation/impact/blocking are non-empty strings; type=decision needs at least two \"options\"; \"owner_action\" is only valid when status=needs_owner and status=fail must NOT carry it. Findings are mandatory when status=fail. Do not include HTML comments; the report layer adds trusted markers.";

pub(crate) fn outcome(stdin_text: &str, env: &RuntimeEnv) -> super::Outcome {
    match run(stdin_text, env) {
        Ok(result) => super::Outcome {
            exit: EXIT_OK,
            stdout: format!("{}\n", json::pretty(&result)),
            stderr: String::new(),
        },
        Err(message) => super::Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!("agent_pi_runtime: {message}\n"),
        },
    }
}

fn run(stdin_text: &str, env: &RuntimeEnv) -> Result<Value, String> {
    let request: Value = serde_json::from_str(stdin_text).map_err(|error| {
        format!(
            "invalid request JSON: {}",
            python_json_error(&error, stdin_text)
        )
    })?;
    let Some(request) = request.as_object() else {
        return Err("invalid request JSON: the request must be a JSON object".to_string());
    };
    let role_value = request
        .get("role")
        .ok_or_else(|| "invalid request JSON: the request has no role".to_string())?;
    let role = py_str(role_value);
    let phase = truthy_text(request.get("phase"));
    let target = truthy_text(request.get("target"));
    let plan = truthy_text(request.get("plan"));
    let dry = is_dry_run(env);
    let prompt = prompt_for(&role, &phase, &target, &plan, env);
    let tools = if dry { READ_TOOLS } else { APPLY_TOOLS };
    let provider = env.get("CRAFTY_PI_PROVIDER").unwrap_or("RTX-6000D");
    let model = env
        .get("CRAFTY_PI_MODEL")
        .unwrap_or("deepseek-v4.1-flash-1m");
    let Some(pi_executable) = env.resolve_optional("pi") else {
        return Err("pi CLI is not installed on this runner".to_string());
    };
    let mut command = vec![
        pi_executable.display().to_string(),
        "-p".to_string(),
        "--mode".to_string(),
        "json".to_string(),
        "--no-session".to_string(),
        "--thinking".to_string(),
        "low".to_string(),
        "--no-context-files".to_string(),
        "--no-skills".to_string(),
        "--no-prompt-templates".to_string(),
        "--no-extensions".to_string(),
        "--no-mcp".to_string(),
        "--provider".to_string(),
        provider.to_string(),
        "--model".to_string(),
        model.to_string(),
        "--tools".to_string(),
        tools.to_string(),
    ];
    if !dry {
        command.push("--approve".to_string());
    }
    command.push(prompt);
    let timeout_seconds = env
        .get("CRAFTY_PI_TIMEOUT")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(1800);
    let output = run_command_with_options(
        &command,
        &RunOptions {
            timeout: std::time::Duration::from_secs(timeout_seconds),
            input: None,
            cwd: Some(&env.root),
            env: &env.vars,
        },
    )
    .map_err(|error| match error {
        RunError::Timeout { .. } => "pi timed out".to_string(),
        RunError::NotFound(_) => "pi CLI is not installed on this runner".to_string(),
        RunError::Spawn { error, .. } => format!("cannot run pi: {error}"),
    })?;
    if output.code != 0 {
        let length = output.stderr.chars().count();
        let stderr: String = output
            .stderr
            .chars()
            .skip(length.saturating_sub(3000))
            .collect();
        return Err(format!("pi exited {}: {stderr}", output.code));
    }
    let mut result =
        parse_pi(&output.stdout).map_err(|message| format!("cannot parse pi result: {message}"))?;
    normalize(&role, &phase, &plan, &mut result, env);
    Ok(result)
}

/// `str(value or "")`: falsy values become the empty string, other values use Python `str()`.
fn truthy_text(value: Option<&Value>) -> String {
    match value {
        Some(value) if py_truthy(value) => py_str(value),
        _ => String::new(),
    }
}

fn is_dry_run(env: &RuntimeEnv) -> bool {
    env.get("CRAFTY_DRY_RUN")
        .map(|value| value.to_lowercase() == "true")
        .unwrap_or(false)
}

fn rules_for(role: &str) -> &'static str {
    match role {
        "planner" => "Read the issue and produce a concrete plan mapping every Acceptance item to files/tests, with failure paths, rollback, and verification. The report writer posts your summary as the plan.",
        "reviewer" => "Review the plan against Acceptance and the repo when phase=plan; review the diff/tests/risk/spec when phase=code. Use request-changes for any blocker.",
        "implementer" => "Work on the target PR branch: edit files, add tests, run fast checks, commit following the repository's documented commit convention, and push to the same branch. Never merge, publish, tag, or change labels. If the target is an issue, report needs_owner instead of inventing a PR.",
        "verifier" => "Independently run the relevant tests against the PR head. Do not change production source. Report reproducible evidence and a complete 40-hex head_sha.",
        "integrator" => "Summarize integration evidence and residual risk. Never merge or publish.",
        "researcher" => "Research the target and report findings with sources.",
        _ => "Produce a precise report.",
    }
}

/// `prompt_for(request)` byte for byte, including the f-string line layout.
fn prompt_for(role: &str, phase: &str, target: &str, plan: &str, env: &RuntimeEnv) -> String {
    let head = current_head(env);
    let context = issue_context(target, env);
    let title = truthy_text(context.get("title"));
    let body = truthy_text(context.get("body"));
    let labels = labels_text(context.get("labels"));
    let expected_plan = plan_text_digest(plan);
    let mut rules = rules_for(role).to_string();
    if is_dry_run(env) {
        rules.push_str(" DRY-RUN: do not edit, commit, push, create PRs, or write to Gitea. Inspect and report only.");
    }
    let phase_suffix = if phase.is_empty() {
        String::new()
    } else {
        format!(" phase={phase}")
    };
    let body_truncated: String = body.chars().take(12000).collect();
    let expected = if expected_plan.is_empty() {
        "(none)"
    } else {
        expected_plan.as_str()
    };
    format!(
        "You are the crafty {role}{phase_suffix} agent for {target}.\n\
         \n\
         Repository root: {root}\n\
         Current checkout HEAD: {head}\n\
         Target title: {title}\n\
         Target labels: {labels}\n\
         Target body:\n\
         {body_truncated}\n\
         \n\
         {rules}\n\
         \n\
         Expected plan_sha: {expected}\n\
         {SCHEMA_HINT}",
        root = env.root.display()
    )
}

/// Python `", ".join(str(label.get("name")) for label in ctx.get("labels", []))`.
fn labels_text(labels: Option<&Value>) -> String {
    let Some(Value::Array(items)) = labels else {
        return String::new();
    };
    items
        .iter()
        .map(|item| match item.get("name") {
            Some(name) => py_str(name),
            None => "None".to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn plan_text_digest(plan: &str) -> String {
    if plan.is_empty() {
        String::new()
    } else {
        plan_digest(plan)
    }
}

fn current_head(env: &RuntimeEnv) -> String {
    let Some(git) = env.resolve_optional("git") else {
        return String::new();
    };
    let git = git.display().to_string();
    let command = vec![git, "rev-parse".to_string(), "HEAD".to_string()];
    match run_command_with_options(
        &command,
        &RunOptions {
            timeout: COMMAND_TIMEOUT,
            input: None,
            cwd: Some(&env.root),
            env: &env.vars,
        },
    ) {
        Ok(output) if output.code == 0 => python_strip(&output.stdout).to_string(),
        _ => String::new(),
    }
}

/// Decode one `tea api --include` answer for the issue context. Any host failure becomes `{}` — the
/// Python `except` branch's result — including an HTTP 4xx/5xx, which tea reports with exit 0. When
/// no status line is present the old exit-code/JSON behavior stands.
fn decode_issue_context(code: i32, stdout: &str, stderr: &str) -> Value {
    if code != 0 {
        return Value::Object(Map::new());
    }
    if let Some(status) = crate::host::tea_http_status(stdout, stderr) {
        if status >= 400 {
            return Value::Object(Map::new());
        }
    }
    match serde_json::from_str(stdout) {
        Ok(Value::Object(map)) => Value::Object(map),
        _ => Value::Object(Map::new()),
    }
}

/// `issue_context(target)`: the `#N` issue, read through `tea api`; `{}` on any host failure.
fn issue_context(target: &str, env: &RuntimeEnv) -> Value {
    let Some(number) = trailing_issue_number(target) else {
        return Value::Object(Map::new());
    };
    let repo = env
        .get("GITEA_REPO")
        .filter(|value| !value.is_empty())
        .or_else(|| {
            env.get("GITHUB_REPOSITORY")
                .filter(|value| !value.is_empty())
        })
        .unwrap_or("");
    let path = format!("/repos/{repo}/issues/{number}");
    let Some(tea) = env.resolve_optional("tea") else {
        return Value::Object(Map::new());
    };
    let tea = tea.display().to_string();
    // tea exits 0 on 4xx/5xx; `--include` puts the status line on stderr so a failed read is
    // classified as the host failure it is instead of becoming the issue context.
    let command = vec![tea, "api".to_string(), "--include".to_string(), path];
    match run_command_with_options(
        &command,
        &RunOptions {
            timeout: COMMAND_TIMEOUT,
            input: None,
            cwd: None,
            env: &env.vars,
        },
    ) {
        Ok(output) => decode_issue_context(output.code, &output.stdout, &output.stderr),
        Err(_) => Value::Object(Map::new()),
    }
}

/// Python `re.search(r"#([0-9]+)$", target)`: the trailing `#N`.
fn trailing_issue_number(target: &str) -> Option<String> {
    let digits_start = target
        .char_indices()
        .rev()
        .take_while(|(_, character)| character.is_ascii_digit())
        .map(|(offset, _)| offset)
        .last()?;
    if target[..digits_start].ends_with('#') {
        Some(target[digits_start..].to_string())
    } else {
        None
    }
}

/// Parse pi's JSON event stream: concatenate every assistant `text` content item, then take the
/// single JSON object the model printed (first `{` through last `}`).
pub(crate) fn parse_pi(stdout: &str) -> Result<Value, String> {
    let mut messages: Vec<String> = Vec::new();
    for line in stdout.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if event.get("type").and_then(Value::as_str) != Some("message_end") {
            continue;
        }
        let Some(message) = event.get("message") else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(Value::Array(content)) = message.get("content") else {
            continue;
        };
        for item in content {
            if item.get("type").and_then(Value::as_str) == Some("text") {
                messages.push(truthy_text(item.get("text")));
            }
        }
    }
    let text = python_strip(&messages.join("\n")).to_string();
    if text.is_empty() {
        return Err("pi produced no assistant text".to_string());
    }
    let start = text.find('{');
    let end = text.rfind('}');
    let (Some(start), Some(end)) = (start, end) else {
        return Err("pi output contains no JSON object".to_string());
    };
    if end <= start {
        return Err("pi output contains no JSON object".to_string());
    }
    let slice = &text[start..=end];
    let result: Value =
        serde_json::from_str(slice).map_err(|error| python_json_error(&error, slice))?;
    if !result.is_object() {
        return Err("pi result must be a JSON object".to_string());
    }
    Ok(result)
}

/// Model output normalization: severity vocabulary, finding defaults, `next_stage`, `plan_sha` and
/// `head_sha`. Mirrors `agent_pi_runtime.py` step for step.
fn normalize(role: &str, phase: &str, plan: &str, result: &mut Value, env: &RuntimeEnv) {
    if let Some(Value::Array(findings)) = result.get_mut("findings") {
        for (index, finding) in findings.iter_mut().enumerate() {
            let Value::Object(map) = finding else {
                continue;
            };
            let severity = truthy_text(map.get("severity"));
            let severity = if severity.is_empty() {
                "medium".to_string()
            } else {
                severity.to_lowercase()
            };
            let normalized = match severity.as_str() {
                "critical" => "blocker",
                "major" => "high",
                "moderate" => "medium",
                "minor" | "info" => "low",
                "warning" => "medium",
                "low" | "medium" | "high" | "blocker" => severity.as_str(),
                _ => "medium",
            };
            map.insert(
                "severity".to_string(),
                Value::String(normalized.to_string()),
            );
            setdefault(map, "id", Value::String(format!("C{}", index + 1)));
            setdefault(
                map,
                "problem",
                map.get("summary")
                    .filter(|value| py_truthy(value))
                    .cloned()
                    .unwrap_or_else(|| Value::String("unspecified".to_string())),
            );
            let required_fix = map
                .get("fix")
                .filter(|value| py_truthy(value))
                .or_else(|| map.get("requiredFix").filter(|value| py_truthy(value)))
                .cloned()
                .unwrap_or_else(|| Value::String("see finding".to_string()));
            setdefault(map, "required_fix", required_fix);
        }
    }
    let status = result.get("status").and_then(Value::as_str).unwrap_or("");
    if let Some(stage) = default_stage(role, phase, status) {
        let Some(map) = result.as_object_mut() else {
            return;
        };
        setdefault(map, "next_stage", Value::String(stage.to_string()));
    }
    if role == "reviewer" && phase == "plan" {
        if let Some(map) = result.as_object_mut() {
            setdefault(map, "plan_sha", Value::String(plan_text_digest(plan)));
        }
    }
    let wants_head =
        matches!(role, "verifier" | "integrator") || (role == "reviewer" && phase == "code");
    if wants_head {
        let head = current_head(env);
        if !head.is_empty() {
            if let Some(map) = result.as_object_mut() {
                map.insert("head_sha".to_string(), Value::String(head));
            }
        }
    }
}

fn setdefault(map: &mut Map<String, Value>, key: &str, value: Value) {
    if !map.contains_key(key) {
        map.insert(key.to_string(), value);
    }
}

fn default_stage(role: &str, phase: &str, status: &str) -> Option<&'static str> {
    if role == "reviewer" {
        return match (phase, status) {
            ("plan", "pass") => Some("ready"),
            ("plan", "fail") => Some("planned"),
            ("code", "pass") => Some("verifying"),
            ("code", "fail") => Some("building"),
            _ => None,
        };
    }
    match (role, status) {
        ("planner", "pass") => Some("planned"),
        ("implementer", "pass" | "fail") => Some(if status == "pass" {
            "verifying"
        } else {
            "building"
        }),
        ("verifier", "pass" | "fail") => Some(if status == "pass" {
            "verifying"
        } else {
            "building"
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_matches_python_shape() {
        let env = RuntimeEnv {
            root: std::path::PathBuf::from("/repo"),
            vars: Vec::new(),
        };
        let prompt = prompt_for("planner", "", "owner/repo#7", "", &env);
        assert!(prompt.starts_with("You are the crafty planner agent for owner/repo#7.\n\n"));
        assert!(prompt.contains("Repository root: /repo\n"));
        assert!(prompt.contains("Current checkout HEAD: \n"));
        assert!(prompt.contains("Target title: \nTarget labels: \nTarget body:\n\n"));
        assert!(prompt.contains("Read the issue and produce a concrete plan"));
        assert!(prompt.contains("Expected plan_sha: (none)\nReturn one JSON object only:"));
        assert!(prompt.ends_with("the report layer adds trusted markers."));
    }

    #[test]
    fn parse_pi_reads_the_assistant_text() {
        let stdout = concat!(
            "{\"type\":\"message_end\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"ignored\"}]}}\n",
            "not json\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"{\\\"status\\\": \\\"pass\\\"}\"}]}}\n",
        );
        assert_eq!(
            parse_pi(stdout).expect("parsed"),
            serde_json::json!({"status": "pass"})
        );
        assert_eq!(
            parse_pi("no events").expect_err("no text"),
            "pi produced no assistant text"
        );
        let no_json = "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"no braces\"}]}}";
        assert_eq!(
            parse_pi(no_json).expect_err("no json"),
            "pi output contains no JSON object"
        );
    }

    #[test]
    fn issue_context_treats_http_errors_as_a_host_failure() {
        let body = "{\"message\": \"Not Found\", \"title\": \"leaked\"}";
        let not_found = "NOTE: no gitea login detected\nHTTP/1.1 404 Not Found\r\n\r\n";
        assert_eq!(
            decode_issue_context(0, body, not_found),
            serde_json::json!({})
        );
        assert_eq!(
            decode_issue_context(0, body, "HTTP/2.0 403 Forbidden\r\n\r\n"),
            serde_json::json!({})
        );
        // A successful `--include` answer still parses; the status line is not part of the body.
        assert_eq!(
            decode_issue_context(
                0,
                "{\"title\":\"t\",\"body\":\"b\",\"labels\":[]}",
                "NOTE: no gitea login detected\nHTTP/1.1 200 OK\r\n\r\n"
            ),
            serde_json::json!({"title": "t", "body": "b", "labels": []})
        );
        // No status line: the old exit-code/JSON branches are unchanged.
        assert_eq!(
            decode_issue_context(0, "{\"title\":\"t\"}", ""),
            serde_json::json!({"title": "t"})
        );
        assert_eq!(
            decode_issue_context(1, "{\"title\":\"t\"}", ""),
            serde_json::json!({})
        );
        assert_eq!(decode_issue_context(0, "[1]", ""), serde_json::json!({}));
    }

    #[test]
    fn trailing_issue_number_matches_python_regex() {
        assert_eq!(
            trailing_issue_number("owner/repo#12").as_deref(),
            Some("12")
        );
        // The Python regex only matches `#N` at the end; a bare `/issues/7` URL is not a match.
        assert_eq!(
            trailing_issue_number("https://host/owner/repo/issues/7"),
            None
        );
        assert_eq!(
            trailing_issue_number("https://host/owner/repo/issues/7#9").as_deref(),
            Some("9")
        );
        assert_eq!(trailing_issue_number("owner/repo"), None);
        assert_eq!(trailing_issue_number("#x"), None);
    }

    #[test]
    fn default_stage_and_severity_normalization_match_python() {
        assert_eq!(default_stage("planner", "", "pass"), Some("planned"));
        assert_eq!(default_stage("reviewer", "plan", "pass"), Some("ready"));
        assert_eq!(default_stage("reviewer", "code", "fail"), Some("building"));
        assert_eq!(default_stage("verifier", "pass", "pass"), Some("verifying"));
        assert_eq!(default_stage("researcher", "", "pass"), None);
        let mut result = serde_json::json!({
            "status": "fail",
            "summary": "x",
            "findings": [
                {"severity": "critical", "summary": "boom"},
                {"severity": "weird", "fix": "fix it"},
                "not-a-dict",
            ],
        });
        let env = RuntimeEnv {
            root: std::path::PathBuf::from("/repo"),
            vars: Vec::new(),
        };
        let plan = "";
        normalize("implementer", "", plan, &mut result, &env);
        let findings = result.get("findings").expect("findings");
        assert_eq!(
            findings[0],
            serde_json::json!({
                "severity": "blocker",
                "summary": "boom",
                "id": "C1",
                "problem": "boom",
                "required_fix": "see finding",
            })
        );
        assert_eq!(findings[1]["severity"], "medium");
        assert_eq!(findings[1]["required_fix"], "fix it");
        assert_eq!(findings[1]["id"], "C2");
        assert_eq!(result["next_stage"], "building");
        assert_eq!(findings[2], "not-a-dict");
    }

    #[test]
    fn reviewer_plan_sets_the_plan_digest() {
        let mut result = serde_json::json!({"status": "pass", "summary": "plan ok"});
        let env = RuntimeEnv {
            root: std::path::PathBuf::from("/repo"),
            vars: Vec::new(),
        };
        normalize("reviewer", "plan", "## Plan\n", &mut result, &env);
        assert_eq!(result["next_stage"], "ready");
        assert_eq!(result["plan_sha"], plan_digest("## Plan\n"));
    }
}
