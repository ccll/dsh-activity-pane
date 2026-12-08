//! `.crafty.json` loading and `workflow` configuration validation for `crafty workflow`.
//!
//! This mirrors `workflow_check.py::load_config`, `workflow_cfg` and `command_repo` step for step,
//! including the wording of every configuration error (they are part of the checked contract).

use std::path::Path;

use serde_json::Value;

use crate::pyjson::{py_str, py_str_repr, python_json_error};

use super::WorkflowError;

/// The validated subset of the config the gate rules need.
#[derive(Debug, Clone, Default)]
pub(crate) struct Config {
    pub owners: Vec<String>,
    pub high_paths: Vec<String>,
    pub required_checks: Vec<String>,
}

/// Python truthiness for a JSON value (`or` fallbacks in the Python code).
pub(crate) fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(boolean)) => *boolean,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

/// Python `read(path)`: UTF-8 with replacement of invalid bytes, `None` on any OS error.
pub(crate) fn read_text(path: &Path) -> Option<String> {
    std::fs::read(path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// Python `load_config(root)`.
pub(crate) fn load_config(root: &Path) -> Result<Value, WorkflowError> {
    let text = read_text(&root.join(".crafty.json"))
        .ok_or_else(|| WorkflowError(".crafty.json is missing".to_string()))?;
    let data: Value = serde_json::from_str(&text).map_err(|error| {
        WorkflowError(format!(
            ".crafty.json is invalid JSON: {}",
            python_json_error(&error, &text)
        ))
    })?;
    if !data.is_object() {
        return Err(WorkflowError(".crafty.json must be an object".to_string()));
    }
    Ok(data)
}

/// Python `(((cfg or {}).get("workflow") or {}).get("enabled"))` truthiness.
pub(crate) fn enabled(config: &Value) -> bool {
    let workflow = match config.get("workflow") {
        Some(value) if truthy(Some(value)) => value,
        _ => return false,
    };
    workflow.is_object() && truthy(workflow.get("enabled"))
}

/// The raw `workflow` value as a JSON object (`{}` when it is falsy; the Python tool then rejects
/// the non-dict truthy cases in `workflow_cfg`).
fn workflow_object(config: &Value) -> Option<&Value> {
    match config.get("workflow") {
        Some(value) if truthy(Some(value)) => Some(value),
        _ => None,
    }
}

fn object_field<'a>(value: Option<&'a Value>, field: &str) -> Option<&'a Value> {
    value.and_then(|value| value.get(field))
}

/// Python `[str(item) for item in value]`, including Python's iteration of strings (characters) and
/// objects (keys). `None` means the value is not iterable; Python would raise `TypeError` there and
/// the port treats it as an empty list (documented in `workflow::mod`).
fn string_list(value: &Value) -> Option<Vec<String>> {
    match value {
        Value::Array(items) => Some(
            items
                .iter()
                .map(|item| match item {
                    Value::String(text) => text.clone(),
                    other => py_str(other),
                })
                .collect(),
        ),
        Value::String(text) => Some(text.chars().map(String::from).collect()),
        Value::Object(map) => Some(map.keys().cloned().collect()),
        _ => None,
    }
}

/// Python iteration over `workflow.owners`: array items are validated as logins later, strings
/// yield characters and objects yield keys exactly as the Python `all(... for item in owners)`
/// loop does. `None` means the value is not iterable (Python `TypeError`).
fn owner_iteration(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::Array(items) => Some(items.clone()),
        Value::String(text) => Some(
            text.chars()
                .map(|character| Value::String(character.to_string()))
                .collect(),
        ),
        Value::Object(map) => Some(map.keys().map(|key| Value::String(key.clone())).collect()),
        _ => None,
    }
}

/// Python `workflow_cfg(config)`, raising the same configuration errors (exit 2 in the Python tool,
/// a `problems` entry when `repo` mode catches it).
pub(crate) fn workflow_cfg(config: &Value) -> Result<Config, WorkflowError> {
    let Some(workflow) = workflow_object(config) else {
        return Err(WorkflowError("workflow.enabled is not true".to_string()));
    };
    if !workflow.is_object() || !truthy(workflow.get("enabled")) {
        return Err(WorkflowError("workflow.enabled is not true".to_string()));
    }
    if truthy(workflow.get("actors")) {
        return Err(WorkflowError(
            "workflow.actors is legacy per-role bot configuration; remove it \
             (every Actions job writes with the built-in token, roles are job/marker provenance)"
                .to_string(),
        ));
    }
    if truthy(object_field(config.get("agent_runtime"), "role_secrets")) {
        return Err(WorkflowError(
            "agent_runtime.role_secrets is legacy per-role token configuration; remove it"
                .to_string(),
        ));
    }
    let Some(owners) = workflow.get("owners") else {
        return Err(WorkflowError(
            "workflow.owners is empty: owner approval cannot be verified".to_string(),
        ));
    };
    if !truthy(Some(owners)) {
        return Err(WorkflowError(
            "workflow.owners is empty: owner approval cannot be verified".to_string(),
        ));
    }
    let Some(owner_items) = owner_iteration(owners) else {
        return Err(WorkflowError(
            "workflow.owners must be a list of logins".to_string(),
        ));
    };
    let mut normalized_owners = Vec::with_capacity(owner_items.len());
    for item in &owner_items {
        let Some(login) = item.as_str() else {
            return Err(WorkflowError(
                "workflow.owners must be a list of logins".to_string(),
            ));
        };
        let trimmed = crate::pyjson::python_strip(login);
        if trimmed.is_empty() {
            return Err(WorkflowError(
                "workflow.owners must be a list of logins".to_string(),
            ));
        }
        normalized_owners.push(trimmed.trim_start_matches('@').to_string());
    }
    let high_paths = match object_field(config.get("risk"), "high_paths") {
        Some(value) if truthy(Some(value)) => string_list(value).unwrap_or_default(),
        _ => Vec::new(),
    };
    let required_checks = match workflow.get("required_checks") {
        Some(value) if truthy(Some(value)) => string_list(value).unwrap_or_default(),
        _ => vec!["ci".to_string()],
    };
    Ok(Config {
        owners: normalized_owners,
        high_paths,
        required_checks,
    })
}

/// `hosting.kind` with the Python `str(... or "github").lower()` fallback.
pub(crate) fn hosting_kind(config: &Value) -> String {
    match object_field(config.get("hosting"), "kind") {
        Some(value) if truthy(Some(value)) => py_str(value).to_lowercase(),
        _ => "github".to_string(),
    }
}

/// `agent_runtime.mode`, when set and truthy.
pub(crate) fn runtime_mode(config: &Value) -> Option<String> {
    let value = object_field(config.get("agent_runtime"), "mode")?;
    truthy(Some(value)).then(|| py_str(value))
}

/// Python `command_repo`: the offline repo-mode checks. Configuration-validation failures are
/// reported as problems (exit 1), not as process errors (exit 2).
pub(crate) fn command_repo(root: &Path, config: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    if let Err(error) = workflow_cfg(config) {
        problems.push(error.0);
        return problems;
    }
    let workflow_doc = root.join("docs").join("spec").join("workflow.md");
    if !workflow_doc.is_file() {
        problems.push("workflow.enabled is true but docs/spec/workflow.md is missing".to_string());
    }
    let host_kind = hosting_kind(config);
    if host_kind == "github" {
        let labels_path = root.join(".github").join("labels.md");
        if !labels_path.is_file() {
            problems.push(format!(
                "label provisioning file is missing for {host_kind}"
            ));
        } else {
            let text = read_text(&labels_path).unwrap_or_default();
            for label in [
                "stage:backlog",
                "stage:planned",
                "stage:ready",
                "hold:info",
                "needs-owner",
            ] {
                if !text.contains(label) {
                    problems.push(format!("label provisioning does not create {label}"));
                }
            }
        }
    } else {
        // Gitea has no labels file: `crafty provision gitea` ships the label table in the crate.
        if !root
            .join("tools")
            .join("crafty")
            .join("Cargo.toml")
            .is_file()
        {
            problems.push(
                "label provisioning needs the shipped toolkit (tools/crafty/Cargo.toml) for `crafty provision gitea`"
                    .to_string(),
            );
        }
    }
    let agent_yml = if host_kind == "github" {
        root.join(".github").join("workflows").join("agent.yml")
    } else {
        root.join(".gitea").join("workflows").join("agent.yml")
    };
    if runtime_mode(config).as_deref() == Some("actions") && !agent_yml.is_file() {
        problems.push("agent_runtime.mode=actions but agent.yml is missing".to_string());
    }
    if runtime_mode(config).as_deref() == Some("actions") && host_kind == "gitea" {
        let provision = root.join("tools").join("crafty").join("Cargo.toml");
        if !provision.is_file() {
            problems.push(
                "agent_runtime.mode=actions on Gitea but the shipped toolkit (tools/crafty) is missing"
                    .to_string(),
            );
        }
    }
    problems
}

/// The `hosting.kind` value is echoed with Python `repr` in the invalid-kind error.
pub(crate) fn invalid_hosting_kind(host_kind: &str) -> WorkflowError {
    WorkflowError(format!(
        "hosting.kind {} is not github/gitea",
        py_str_repr(host_kind)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_config() -> Value {
        serde_json::json!({
            "hosting": {"kind": "github"},
            "workflow": {
                "enabled": true,
                "owners": ["@owner-login"],
                "required_checks": ["ci"],
            },
            "risk": {"high_paths": ["src/auth/"]},
        })
    }

    #[test]
    fn workflow_cfg_normalizes_owners_and_defaults() {
        let config = workflow_cfg(&valid_config()).expect("valid config");
        assert_eq!(config.owners, vec!["owner-login".to_string()]);
        assert_eq!(config.required_checks, vec!["ci".to_string()]);
        assert_eq!(config.high_paths, vec!["src/auth/".to_string()]);

        let minimal = serde_json::json!({"workflow": {"enabled": true, "owners": ["owner"]}});
        let config = workflow_cfg(&minimal).expect("minimal config");
        assert_eq!(config.required_checks, vec!["ci".to_string()]);
        assert!(config.high_paths.is_empty());
    }

    #[test]
    fn workflow_cfg_rejections_match_python() {
        let cases = [
            (
                serde_json::json!({"workflow": {"enabled": false, "owners": ["o"]}}),
                "workflow.enabled is not true",
            ),
            (
                serde_json::json!({"workflow": {"enabled": true, "owners": ["owner"], "actors": {"planner": ["legacy-bot"]}}}),
                "workflow.actors is legacy per-role bot configuration; remove it (every Actions job writes with the built-in token, roles are job/marker provenance)",
            ),
            (
                serde_json::json!({"workflow": {"enabled": true, "owners": ["owner"]}, "agent_runtime": {"mode": "actions", "role_secrets": {"planner": "PLANNER_TOKEN"}}}),
                "agent_runtime.role_secrets is legacy per-role token configuration; remove it",
            ),
            (
                serde_json::json!({"workflow": {"enabled": true}}),
                "workflow.owners is empty: owner approval cannot be verified",
            ),
            (
                serde_json::json!({"workflow": {"enabled": true, "owners": []}}),
                "workflow.owners is empty: owner approval cannot be verified",
            ),
            (
                serde_json::json!({"workflow": {"enabled": true, "owners": ["ok", "  "]}}),
                "workflow.owners must be a list of logins",
            ),
            (
                serde_json::json!({"workflow": {"enabled": true, "owners": [12]}}),
                "workflow.owners must be a list of logins",
            ),
        ];
        for (config, expected) in cases {
            let error = workflow_cfg(&config).expect_err("must be rejected");
            assert_eq!(error.0, expected);
        }
    }

    #[test]
    fn hosting_and_runtime_have_python_fallbacks() {
        assert_eq!(hosting_kind(&serde_json::json!({})), "github");
        assert_eq!(
            hosting_kind(&serde_json::json!({"hosting": {"kind": "GITEA"}})),
            "gitea"
        );
        assert_eq!(
            runtime_mode(&serde_json::json!({"agent_runtime": {"mode": "actions"}})).as_deref(),
            Some("actions")
        );
        assert_eq!(runtime_mode(&serde_json::json!({})), None);
    }

    #[test]
    fn repo_mode_reports_missing_files_in_python_order() {
        let directory = std::env::temp_dir().join(format!(
            "crafty-workflow-repo-config-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).expect("create temp dir");
        let problems = command_repo(&directory, &valid_config());
        assert_eq!(
            problems,
            vec![
                "workflow.enabled is true but docs/spec/workflow.md is missing".to_string(),
                "label provisioning file is missing for github".to_string(),
            ]
        );
        let _ = std::fs::remove_dir_all(&directory);
    }
}
