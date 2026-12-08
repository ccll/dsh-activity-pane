//! Read-only host verification for `crafty host-provision` (`host_provision.py::verify_host`).
//!
//! The report has two lists: `findings` are contract violations (drift), `unverified` are blind
//! spots. The 3.0 port has no blind spots for labels or contexts: the project's embedded label table
//! and context mapper are authoritative (the Python helper had to import the project's copy of
//! `gitea_provision.py`, and reported "unverified" when that copy was broken or missing — a
//! divergence documented in [`crate::host_provision`]).
//!
//! Every read goes through a [`GiteaApi`]: the real adapter runs `tea api` with the isolated admin
//! login, the self-test substitutes canned responses exactly like the Python self-test's `fake_api`.
//! A failed read is treated as the baseline's `404` handling: labels become "cannot read the
//! repository labels", branch protection "is missing", and the `CRAFTY_AGENT_APPLY` variable
//! "is missing". Python could distinguish a 403 on the variables endpoint (its `ok` tuple included
//! it) and list it as unverified; the host CLI exposes no status code, so the port reports the
//! stronger finding instead (documented divergence).

use serde_json::Value;

use crate::provision::labels::{
    expected_labels as manifest_expected_labels, manifest, protection_contexts,
};
use crate::provision::{required_checks, truthy, Host};
use crate::pyjson::{py_repr, py_str_repr};

/// One read-only API call; `Err` is a failed request (treated as the baseline's 404).
pub(crate) trait GiteaApi {
    fn get(&self, path: &str) -> Result<Value, String>;
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct VerifyReport {
    pub findings: Vec<String>,
    pub unverified: Vec<String>,
    /// Retired labels still present on the host. These are not drift (the automatic apply path does
    /// not retire), so they never trigger a re-apply; the owner runs `provision labels --retire`.
    pub owner_actions: Vec<String>,
}

/// `_as_list`: a plain list, or the `items`/`secrets`/`variables` list of a wrapped payload.
fn as_list(payload: &Value) -> Vec<Value> {
    match payload {
        Value::Array(items) => items.clone(),
        Value::Object(map) => {
            for key in ["items", "secrets", "variables"] {
                if let Some(Value::Array(items)) = map.get(key) {
                    return items.clone();
                }
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn repo_slug(config: &Value) -> Result<(String, String), String> {
    let url =
        crate::cli::config_string(config.get("hosting").and_then(|hosting| hosting.get("url")));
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

/// Python `urllib.parse.quote(value)` (default `safe='/'`).
fn quote(value: &str) -> String {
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

/// The label names the verifier expects: the manifest's Gitea set plus a configured gate label
/// that is not part of it (the labels `provision gitea` creates).
pub(crate) fn expected_labels(config: &Value) -> Vec<String> {
    manifest_expected_labels(config, Host::Gitea)
        .into_iter()
        .map(|label| label.name)
        .collect()
}

/// Read every repository label page. Gitea caps the page size at 50 regardless of `limit`, so a
/// single-page read reports the labels after the first 50 (`stage:*` on a mature repository) as
/// missing (issue #110). A failed page is a failed label read; the caller reports the baseline's
/// "cannot read the repository labels" finding. The 20-page cap bounds a pathological host.
fn read_labels(api: &dyn GiteaApi, base: &str) -> Result<Vec<Value>, String> {
    const PAGE_SIZE: usize = 50;
    const MAX_PAGES: usize = 20;
    let mut labels: Vec<Value> = Vec::new();
    for page in 1..=MAX_PAGES {
        let payload = api.get(&format!("{base}/labels?limit={PAGE_SIZE}&page={page}"))?;
        let items = as_list(&payload);
        let count = items.len();
        labels.extend(items);
        if count < PAGE_SIZE {
            break;
        }
    }
    Ok(labels)
}

/// `host_provision.py::verify_host`: read-only drift report.
pub(crate) fn verify_host(config: &Value, api: &dyn GiteaApi) -> Result<VerifyReport, String> {
    let mut report = VerifyReport::default();
    let (owner, repo) = repo_slug(config)?;
    let hosting = config.get("hosting");
    let branch = {
        let branch =
            crate::cli::config_string(hosting.and_then(|hosting| hosting.get("default_branch")));
        if branch.is_empty() {
            "main".to_string()
        } else {
            branch
        }
    };
    let checks = required_checks(config);
    if truthy(
        config
            .get("workflow")
            .and_then(|workflow| workflow.get("actors")),
    ) || truthy(
        config
            .get("agent_runtime")
            .and_then(|runtime| runtime.get("role_secrets")),
    ) {
        report.findings.push(
            "legacy workflow.actors / agent_runtime.role_secrets are present; crafty 2.19.0 uses \
             the built-in Actions token and has no role bot identities"
                .to_string(),
        );
    }
    let base = format!("/repos/{}/{}", quote(&owner), quote(&repo));

    // Labels: the embedded table is authoritative, so there is no "unverified" case.
    match read_labels(api, &base) {
        Ok(labels) => {
            let mut names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
            let mut archived: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            for item in labels.iter().filter(|item| item.is_object()) {
                let name = crate::host::json_value_to_str(item.get("name"));
                let is_archived = item
                    .get("is_archived")
                    .or_else(|| item.get("archived"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if is_archived {
                    archived.insert(name.clone());
                }
                names.insert(name);
            }
            let mut missing: Vec<String> = expected_labels(config)
                .into_iter()
                .filter(|name| !names.contains(name))
                .collect();
            missing.sort();
            for name in missing {
                report.findings.push(format!("label {name} is missing"));
            }
            // Retired labels are an owner action, not drift: `provision gitea --apply` only creates
            // missing labels, so counting them as findings would re-apply forever.
            for retired in manifest().retired_for(Host::Gitea) {
                // An archived retired label is the completed state (the life-cycle audit agrees);
                // counting it as an owner action would make every refresh report it forever.
                if names.contains(&retired.name) && !archived.contains(&retired.name) {
                    report.owner_actions.push(format!(
                        "retired label {} is still on the host (action {} since {}); run `crafty provision labels --host gitea --apply --retire`",
                        py_str_repr(&retired.name),
                        retired.action.as_str(),
                        retired.since
                    ));
                }
            }
        }
        Err(_) => report
            .findings
            .push("cannot read the repository labels".to_string()),
    }

    // Branch protection.
    let expected_contexts = protection_contexts(&checks);
    let mut current: Option<Value> = None;
    if let Ok(payload) = api.get(&format!("{base}/branch_protections")) {
        for rule in as_list(&payload) {
            if rule.is_object() && rule_identity(&rule) == branch {
                current = Some(rule);
                break;
            }
        }
    }
    match current {
        None => report
            .findings
            .push(format!("branch protection for {branch} is missing")),
        Some(rule) => {
            let contexts: Vec<String> = match rule.get("status_check_contexts") {
                Some(Value::Array(items)) => items.iter().map(crate::pyjson::py_str).collect(),
                Some(Value::Null) | None => Vec::new(),
                Some(other) => vec![crate::pyjson::py_str(other)],
            };
            for context in &expected_contexts {
                if !contexts.contains(context) {
                    report.findings.push(format!(
                        "branch protection is missing the required context {}",
                        py_str_repr(context)
                    ));
                }
            }
            if !matches!(rule.get("enable_status_check"), Some(Value::Bool(true))) {
                report
                    .findings
                    .push("branch protection does not enable status checks".to_string());
            }
            if !matches!(rule.get("enable_push"), Some(Value::Bool(false))) {
                report
                    .findings
                    .push("branch protection allows a direct push".to_string());
            }
            if !matches!(rule.get("enable_force_push"), Some(Value::Bool(false))) {
                report
                    .findings
                    .push("branch protection allows a force-push".to_string());
            }
            let approvals = rule.get("required_approvals");
            let valid_zero =
                matches!(approvals, Some(Value::Number(number)) if number.as_i64() == Some(0));
            if !valid_zero {
                report.findings.push(format!(
                    "branch protection must require 0 approvals (one built-in identity cannot \
                     approve its own PR); found {}",
                    approvals.map_or_else(|| "None".to_string(), py_repr)
                ));
            }
        }
    }

    // The Actions variable.
    match api.get(&format!("{base}/actions/variables/CRAFTY_AGENT_APPLY")) {
        Err(_) => report
            .findings
            .push("repository variable CRAFTY_AGENT_APPLY is missing".to_string()),
        Ok(payload) => {
            if let Value::Object(map) = &payload {
                let value = map.get("data").or_else(|| map.get("value"));
                let rendered = match value {
                    Some(Value::String(text)) => text.to_lowercase(),
                    Some(other) => crate::pyjson::py_str(other).to_lowercase(),
                    None => "none".to_string(),
                };
                if rendered != "true" {
                    report
                        .findings
                        .push("CRAFTY_AGENT_APPLY is not true".to_string());
                }
            }
        }
    }
    Ok(report)
}

fn rule_identity(rule: &Value) -> String {
    for field in ["branch_name", "rule_name"] {
        let value = rule.get(field);
        if truthy(value) {
            return crate::pyjson::py_str(value.expect("checked above"));
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct FakeApi {
        responses: BTreeMap<String, Value>,
        failures: Vec<String>,
    }

    impl FakeApi {
        fn new(responses: BTreeMap<String, Value>, failures: Vec<String>) -> Self {
            FakeApi {
                responses,
                failures,
            }
        }
    }

    impl GiteaApi for FakeApi {
        fn get(&self, path: &str) -> Result<Value, String> {
            if self.failures.iter().any(|failure| failure == path) {
                return Err("not found".to_string());
            }
            Ok(self
                .responses
                .get(path)
                .cloned()
                .unwrap_or(Value::Object(Default::default())))
        }
    }

    fn config(required_checks: Value) -> Value {
        serde_json::json!({
            "hosting": {
                "kind": "gitea",
                "url": "https://gitea.example.invalid/acme/demo",
                "default_branch": "main",
                "gate_labels": {"full_ci": "gate:heavy"}
            },
            "workflow": {"enabled": true, "required_checks": required_checks}
        })
    }

    fn labels_path(page: usize) -> String {
        format!("/repos/acme/demo/labels?limit=50&page={page}")
    }

    fn base_paths() -> (String, String, String) {
        (
            labels_path(1),
            "/repos/acme/demo/branch_protections".to_string(),
            "/repos/acme/demo/actions/variables/CRAFTY_AGENT_APPLY".to_string(),
        )
    }

    fn all_labels() -> Value {
        let items: Vec<Value> = manifest()
            .active(Host::Gitea)
            .map(|label| serde_json::json!({"name": label.name}))
            .collect();
        Value::Array(items)
    }

    fn protection(approvals: Option<Value>) -> Value {
        let mut rule = serde_json::json!({
            "branch_name": "main",
            "enable_status_check": true,
            "status_check_contexts": ["ci / ci (pull_request)"],
            "enable_push": false,
            "enable_force_push": false,
        });
        if let Some(approvals) = approvals {
            rule["required_approvals"] = approvals;
        }
        Value::Array(vec![rule])
    }

    fn responses(labels: Value, protections: Value, variable: Value) -> BTreeMap<String, Value> {
        let (labels_path, protection_path, variable_path) = base_paths();
        let mut map = BTreeMap::new();
        map.insert(labels_path, labels);
        map.insert(protection_path, protections);
        map.insert(variable_path, variable);
        map
    }

    #[test]
    fn provisioned_host_has_no_findings() {
        let config = config(serde_json::json!(["ci / ci (pull_request)"]));
        let api = FakeApi::new(
            responses(
                all_labels(),
                protection(Some(Value::from(0))),
                serde_json::json!({"name": "CRAFTY_AGENT_APPLY", "data": "true"}),
            ),
            Vec::new(),
        );
        let report = verify_host(&config, &api).expect("verify");
        assert_eq!(report.findings, Vec::<String>::new());
        assert_eq!(report.unverified, Vec::<String>::new());
    }

    #[test]
    fn an_archived_retired_label_is_not_an_owner_action() {
        let mut items: Vec<Value> = manifest()
            .active(Host::Gitea)
            .map(|label| serde_json::json!({"name": label.name, "is_archived": false}))
            .collect();
        items.push(serde_json::json!({"name": "in-progress", "is_archived": true}));
        items.push(serde_json::json!({"name": "ci", "is_archived": false}));
        let api = FakeApi::new(
            responses(
                Value::Array(items),
                protection(Some(Value::from(0))),
                serde_json::json!({"data": "true"}),
            ),
            Vec::new(),
        );
        let report = verify_host(&config(serde_json::json!(["ci"])), &api).expect("verify");
        assert!(
            report
                .owner_actions
                .iter()
                .all(|action| !action.contains("in-progress")),
            "archived in-progress must not be an owner action: {:?}",
            report.owner_actions
        );
        // `ci` is retired but not archived: it is still an owner action.
        assert!(
            report
                .owner_actions
                .iter()
                .any(|action| action.contains("ci")),
            "unarchived ci must be an owner action: {:?}",
            report.owner_actions
        );
    }

    #[test]
    fn drift_detection_matches_the_python_self_test() {
        let config = config(serde_json::json!(["ci / ci (pull_request)"]));
        let (labels_path, protection_path, variable_path) = base_paths();
        let api = FakeApi::new(
            BTreeMap::from([
                (
                    labels_path,
                    Value::Array(vec![serde_json::json!({"name": "stage:planned"})]),
                ),
                (protection_path, Value::Array(Vec::new())),
                (
                    variable_path,
                    serde_json::json!({"name": "CRAFTY_AGENT_APPLY", "data": "false"}),
                ),
            ]),
            Vec::new(),
        );
        let report = verify_host(&config, &api).expect("verify");
        let joined = report.findings.join("\n");
        for expected in [
            "label stage:backlog is missing",
            "branch protection for main is missing",
            "CRAFTY_AGENT_APPLY is not true",
        ] {
            assert!(joined.contains(expected), "missing {expected}: {joined}");
        }
    }

    #[test]
    fn approval_count_must_be_zero() {
        let config = config(serde_json::json!(["ci"]));
        let api = FakeApi::new(
            responses(
                all_labels(),
                protection(Some(Value::from(1))),
                serde_json::json!({"data": "true"}),
            ),
            Vec::new(),
        );
        let report = verify_host(&config, &api).expect("verify");
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.contains("0 approvals")));

        let api = FakeApi::new(
            responses(
                all_labels(),
                protection(None),
                serde_json::json!({"data": "true"}),
            ),
            Vec::new(),
        );
        let report = verify_host(&config, &api).expect("verify");
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.contains("0 approvals")));
    }

    #[test]
    fn missing_reads_are_findings() {
        let config = config(serde_json::json!(["ci"]));
        let (labels_path, protection_path, variable_path) = base_paths();
        let api = FakeApi::new(
            BTreeMap::new(),
            vec![labels_path, protection_path, variable_path],
        );
        let report = verify_host(&config, &api).expect("verify");
        let joined = report.findings.join("\n");
        assert!(joined.contains("cannot read the repository labels"));
        assert!(joined.contains("branch protection for main is missing"));
        assert!(joined.contains("CRAFTY_AGENT_APPLY is missing"));
    }

    #[test]
    fn labels_after_the_first_page_are_not_missing() {
        // Gitea caps the page size at 50; a mature repository's `stage:*` labels live on page 2.
        // One single-page read reported them as missing (issue #110).
        let mut map = responses(
            Value::Array(
                (0..50)
                    .map(|index| serde_json::json!({"name": format!("filler-{index}")}))
                    .collect(),
            ),
            protection(Some(Value::from(0))),
            serde_json::json!({"data": "true"}),
        );
        map.insert(labels_path(2), all_labels());
        let api = FakeApi::new(map, Vec::new());
        let report = verify_host(&config(serde_json::json!(["ci / ci (pull_request)"])), &api)
            .expect("verify");
        assert_eq!(
            report.findings,
            Vec::<String>::new(),
            "page-2 labels must not be reported missing: {:?}",
            report.findings
        );
    }

    #[test]
    fn a_failed_later_label_page_is_a_finding() {
        let mut map = responses(
            Value::Array(
                (0..50)
                    .map(|index| serde_json::json!({"name": format!("filler-{index}")}))
                    .collect(),
            ),
            protection(Some(Value::from(0))),
            serde_json::json!({"data": "true"}),
        );
        map.insert(labels_path(2), Value::Array(Vec::new()));
        let api = FakeApi::new(map, vec![labels_path(2)]);
        let report = verify_host(&config(serde_json::json!(["ci"])), &api).expect("verify");
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.contains("cannot read the repository labels")),
            "a failed page must be a label-read finding: {:?}",
            report.findings
        );
    }

    #[test]
    fn legacy_identity_tables_are_drift() {
        let mut config = config(serde_json::json!(["ci"]));
        config["workflow"]["actors"] = serde_json::json!({"planner": "bot"});
        let api = FakeApi::new(
            responses(
                all_labels(),
                protection(Some(Value::from(0))),
                serde_json::json!({"data": "true"}),
            ),
            Vec::new(),
        );
        let report = verify_host(&config, &api).expect("verify");
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.contains("legacy workflow.actors")));
    }
}
