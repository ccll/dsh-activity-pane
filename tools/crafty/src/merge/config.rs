//! `.crafty.json` loading and the `risk.auto_merge` policy for `crafty merge`.
//!
//! Python baseline: `auto_merge.py::load_config`/`policy`. Both are transcribed with their Python
//! truthiness (`or` fallbacks, `bool()` defaults), including the `SystemExit` wording of a config
//! that cannot be read or parsed (that path exits 1 in the Python tool even though its docstring
//! advertises exit 2 for configuration errors — the port keeps the observable exit code).
//!
//! Deliberate normalizations (listed again in `merge::mod`): values Python would only reach through
//! `AttributeError`/`TypeError` tracebacks (a truthy `risk`/`auto_merge`/`workflow` that is not an
//! object, non-iterable `high_paths`/`require_checks`/`owners`) are read as empty/default here.
//! `allow_risk` is parsed by the Python `policy()` but never consulted by `classify()`, so the port
//! does not carry it.

use std::path::Path;

use serde_json::Value;

use crate::pyjson::{py_str, python_json_error, python_os_error};

/// Defaults `auto_merge.py` applies when the corresponding config key is absent or falsy.
pub(crate) const DEFAULT_GATE_PATHS: [&str; 6] = [
    ".github/",
    ".gitea/",
    "tests/",
    "tools/",
    "docs/spec/",
    ".crafty.json",
];
pub(crate) const DEFAULT_CHECK_NAMES: [&str; 1] = ["ci"];

/// A configuration failure: printed as `auto_merge: <message>` and `SystemExit`'s exit code 1.
#[derive(Debug)]
pub(crate) struct ConfigError(pub String);

/// Python truthiness for a JSON value (`or` fallbacks and `bool(...)` defaults).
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

/// Python `str(value)` when the value is truthy, `fallback` otherwise (`str(x or fallback)`).
fn or_default(value: Option<&Value>, fallback: &str) -> String {
    if truthy(value) {
        py_str(value.expect("truthy implies a value"))
    } else {
        fallback.to_string()
    }
}

/// Python `bool(value)` with a key default: `bool(mapping.get(key, default))`. A present `null`
/// is falsy; a merely absent key takes the default.
fn bool_field(mapping: &Value, field: &str, default: bool) -> bool {
    match mapping.get(field) {
        None => default,
        Some(value) => truthy(Some(value)),
    }
}

/// Python `[str(item) for item in value]` for an iterable; `None` when the value is not iterable
/// (Python raises `TypeError` there; the port treats it as empty). Strings iterate as characters
/// and objects iterate as keys, exactly like Python.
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

/// The truthy `object` for `(x or {})`: a non-object truthy value is treated as empty (documented
/// normalization; Python would raise `AttributeError` on `.get`).
fn object_or_empty(value: Option<&Value>) -> Value {
    match value {
        Some(value @ Value::Object(_)) if truthy(Some(value)) => value.clone(),
        _ => Value::Object(Default::default()),
    }
}

/// The validated subset of `.crafty.json` the merge rules read (`auto_merge.py::policy`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Policy {
    pub high_paths: Vec<String>,
    pub gate_paths: Vec<String>,
    pub enabled: bool,
    pub label: String,
    pub human_label: String,
    pub checks: Vec<String>,
    pub require_review: bool,
    pub review_check: String,
    pub require_spec: bool,
    pub workflow: bool,
    pub owners: Vec<String>,
}

/// Python `policy(cfg)`.
pub(crate) fn policy(config: &Value) -> Policy {
    let risk = object_or_empty(config.get("risk"));
    let auto = object_or_empty(risk.get("auto_merge"));

    let high_paths = match risk.get("high_paths") {
        Some(value) if truthy(Some(value)) => string_list(value).unwrap_or_default(),
        _ => Vec::new(),
    };
    let gate_paths = match risk.get("gate_paths") {
        Some(value) if truthy(Some(value)) => match string_list(value) {
            Some(paths) => paths,
            None => DEFAULT_GATE_PATHS
                .iter()
                .map(|path| path.to_string())
                .collect(),
        },
        _ => DEFAULT_GATE_PATHS
            .iter()
            .map(|path| path.to_string())
            .collect(),
    };
    let checks = match auto.get("require_checks") {
        Some(value) if truthy(Some(value)) => match string_list(value) {
            Some(checks) => checks,
            None => DEFAULT_CHECK_NAMES
                .iter()
                .map(|check| check.to_string())
                .collect(),
        },
        _ => DEFAULT_CHECK_NAMES
            .iter()
            .map(|check| check.to_string())
            .collect(),
    };
    let workflow_config = match config.get("workflow") {
        Some(value @ Value::Object(_)) => value,
        _ => &Value::Null,
    };
    let owners = match workflow_config.get("owners") {
        Some(value) if truthy(Some(value)) => string_list(value)
            .unwrap_or_default()
            .into_iter()
            .map(|owner| owner.trim_start_matches('@').to_string())
            .collect(),
        _ => Vec::new(),
    };
    Policy {
        high_paths,
        gate_paths,
        enabled: bool_field(&auto, "enabled", true),
        label: or_default(auto.get("label"), "auto-merge"),
        human_label: or_default(auto.get("human_approval_label"), "owner-approved"),
        checks,
        require_review: bool_field(&auto, "require_review", true),
        review_check: or_default(auto.get("review_check"), "review"),
        require_spec: bool_field(&auto, "require_spec", false),
        workflow: workflow_config
            .get("enabled")
            .is_some_and(|value| truthy(Some(value))),
        owners,
    }
}

/// Python `os.path.abspath`: join with the current directory when relative, then `normpath`.
pub(crate) fn python_abspath(path: &str) -> String {
    let joined = if path.starts_with('/') {
        path.to_string()
    } else {
        let cwd = std::env::current_dir()
            .map(|directory| directory.to_string_lossy().into_owned())
            .unwrap_or_default();
        if path.is_empty() {
            cwd
        } else {
            format!("{cwd}/{path}")
        }
    };
    python_normpath(&joined)
}

/// Python `os.path.normpath` for POSIX paths: collapse `.`/`..` and duplicate separators.
fn python_normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let mut out = String::new();
    if absolute {
        out.push('/');
    }
    out.push_str(&parts.join("/"));
    if out.is_empty() {
        ".".to_string()
    } else {
        out
    }
}

/// Python `load_config(root)`: read `<root>/.crafty.json` as UTF-8 JSON.
pub(crate) fn load_config(root: &Path) -> Result<Value, ConfigError> {
    let path = root.join(".crafty.json");
    let bytes = std::fs::read(&path).map_err(|error| {
        ConfigError(format!(
            "cannot read .crafty.json: {}",
            python_os_error(&error, &path.to_string_lossy())
        ))
    })?;
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            let bytes = error.as_bytes();
            let position = error.utf8_error().valid_up_to();
            let byte = bytes.get(position).copied().unwrap_or(0);
            return Err(ConfigError(format!(
                "cannot read .crafty.json: 'utf-8' codec can't decode byte 0x{byte:02x} in \
                 position {position}: invalid start byte"
            )));
        }
    };
    let value: Value = serde_json::from_str(&text).map_err(|error| {
        ConfigError(format!(
            "cannot read .crafty.json: {}",
            python_json_error(&error, &text)
        ))
    })?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(text: &str) -> Value {
        serde_json::from_str(text).expect("valid config")
    }

    #[test]
    fn defaults_match_python_policy() {
        let pol = policy(&config("{}"));
        assert_eq!(pol.high_paths, Vec::<String>::new());
        assert_eq!(
            pol.gate_paths,
            vec![
                ".github/",
                ".gitea/",
                "tests/",
                "tools/",
                "docs/spec/",
                ".crafty.json"
            ]
        );
        assert!(pol.enabled);
        assert_eq!(pol.label, "auto-merge");
        assert_eq!(pol.human_label, "owner-approved");
        assert_eq!(pol.checks, vec!["ci"]);
        assert!(pol.require_review);
        assert_eq!(pol.review_check, "review");
        assert!(!pol.require_spec);
        assert!(!pol.workflow);
        assert!(pol.owners.is_empty());
    }

    #[test]
    fn config_values_override_and_or_fallbacks_apply() {
        let pol = policy(&config(
            r#"{
                "risk": {
                    "high_paths": ["auth/", "src/api/**"],
                    "gate_paths": [],
                    "auto_merge": {
                        "enabled": false,
                        "label": "",
                        "human_approval_label": "@owner-approved",
                        "require_checks": ["ci", "review"],
                        "require_review": false,
                        "review_check": "review",
                        "require_spec": true
                    }
                },
                "workflow": {"enabled": true, "owners": ["@owner-login"]}
            }"#,
        ));
        assert_eq!(pol.high_paths, vec!["auth/", "src/api/**"]);
        // An empty `gate_paths` list is falsy in Python, so the defaults come back.
        assert!(pol.gate_paths.contains(&".github/".to_string()));
        assert!(!pol.enabled);
        assert_eq!(pol.label, "auto-merge");
        // `policy()` does not strip the human approval label.
        assert_eq!(pol.human_label, "@owner-approved");
        assert_eq!(pol.checks, vec!["ci", "review"]);
        assert!(!pol.require_review);
        assert!(pol.require_spec);
        assert!(pol.workflow);
        assert_eq!(pol.owners, vec!["owner-login"]);
    }

    #[test]
    fn null_enabled_and_require_review_are_falsy_like_python() {
        let pol = policy(&config(
            r#"{"risk": {"auto_merge": {"enabled": null, "require_review": null}}}"#,
        ));
        assert!(!pol.enabled);
        assert!(!pol.require_review);
    }

    #[test]
    fn abspath_matches_python_normpath() {
        assert_eq!(python_abspath("/tmp/x/./y/../z"), "/tmp/x/z");
        assert_eq!(python_abspath("/tmp//x/"), "/tmp/x");
        assert_eq!(python_normpath(""), ".");
        assert_eq!(python_normpath("a/../../b"), "../b");
        assert_eq!(python_normpath("/../b"), "/b");
        assert!(python_abspath(".").ends_with(
            &std::env::current_dir()
                .unwrap()
                .to_string_lossy()
                .to_string()
        ));
    }

    #[test]
    fn load_config_reports_python_errors() {
        let root = std::env::temp_dir().join(format!(
            "crafty-merge-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create root");
        let missing = load_config(&root).expect_err("missing config");
        assert!(missing
            .0
            .starts_with("cannot read .crafty.json: [Errno 2] No such file or directory: '"));
        assert!(missing.0.ends_with("/.crafty.json'"));
        std::fs::write(root.join(".crafty.json"), "{\"a\":1,}").expect("write config");
        let invalid = load_config(&root).expect_err("invalid json");
        assert_eq!(
            invalid.0,
            "cannot read .crafty.json: Expecting property name enclosed in double quotes: line 1 column 8 (char 7)"
        );
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
