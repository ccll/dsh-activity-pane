//! The label table, protection-context mapper and protection payloads for `crafty provision`.
//!
//! This module is the single 3.0 source for the framework label set (the Python
//! `gitea_provision.py::LABELS` table plus the `approved-for-ci`/`dependencies`/`chore` rows the
//! `.gitea/labels.sh` template created) and for the two protection payloads:
//!
//! - GitHub: one repository ruleset named after the default branch, with `deletion`,
//!   `non_fast_forward`, `pull_request` (`required_approving_review_count=0`, thread resolution,
//!   optional CODEOWNERS review) and `required_status_checks` rules; the `merge_queue` rule is
//!   appended only when the repository owner is an Organization and the queue is not disabled.
//!   This is `apply-protection.sh::github_payload` with the required-check list taken from
//!   `workflow.required_checks` (the script hardcodes the aggregate `ci`; the default config has
//!   exactly that, so the shipped payload is byte-identical).
//! - Gitea: one `branch_protections` rule (`enable_push=false`, `enable_force_push=false`,
//!   `required_approvals=0`, `enable_status_check=true`, status contexts from
//!   `workflow.required_checks` through [`protection_contexts`], deletion disabled, stale
//!   approvals dismissed). This merges `apply-protection.sh::gitea_payload` (the richer field set,
//!   including the opt-in merge-queue fields) with `gitea_provision.py::ensure_protection`; every
//!   field the Python baseline writes or verifies is present with the same value.
//!
//! Payloads are rendered by hand in Python `json.dumps(..., indent=2, ensure_ascii=False)` order and
//! spacing, because `serde_json`'s map sorts keys and the Phase B ADR froze the dependency set
//! (no `preserve_order`/`indexmap`). The differential harness compares the payloads as JSON, so the
//! rendering only has to be valid JSON with Python's layout for the printed plan.

use std::sync::OnceLock;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::provision::Host;
use crate::pyjson::quote;

/// Path of the single label manifest inside a project (`tools/crafty/src/provision/labels_manifest.json`).
pub(crate) const MANIFEST_PATH: &str = "tools/crafty/src/provision/labels_manifest.json";

/// The embedded manifest; the crate copy and the project copy must stay byte-identical.
const MANIFEST_JSON: &str = include_str!("labels_manifest.json");

/// The two hosts a label can live on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LabelHost {
    Github,
    Gitea,
}

impl LabelHost {
    pub(crate) fn matches(self, host: Host) -> bool {
        matches!(
            (self, host),
            (LabelHost::Github, Host::Github) | (LabelHost::Gitea, Host::Gitea)
        )
    }
}

/// `machine` labels are read by the workflow/checker; `convention` labels are human triage only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LabelClass {
    Machine,
    Convention,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct ManifestLabel {
    pub name: String,
    pub color: String,
    pub description: String,
    pub hosts: Vec<LabelHost>,
    pub class: LabelClass,
}

impl ManifestLabel {
    pub(crate) fn on(&self, host: Host) -> bool {
        self.hosts.iter().any(|declared| declared.matches(host))
    }
}

/// The object-level action a retired label takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RetireAction {
    Rename,
    Map,
    Archive,
    Detach,
    Delete,
}

impl RetireAction {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            RetireAction::Rename => "rename",
            RetireAction::Map => "map",
            RetireAction::Archive => "archive",
            RetireAction::Detach => "detach",
            RetireAction::Delete => "delete",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RetireScope {
    Open,
    All,
}

impl RetireScope {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            RetireScope::Open => "open",
            RetireScope::All => "all",
        }
    }
}

/// One retired label: the definition-level action plus the object-level range.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct RetiredLabel {
    pub name: String,
    pub since: String,
    pub action: RetireAction,
    #[serde(default)]
    pub replaced_by: Option<String>,
    #[serde(default)]
    pub scope: Option<RetireScope>,
    pub hosts: Vec<LabelHost>,
    #[serde(default)]
    pub note: Option<String>,
}

impl RetiredLabel {
    pub(crate) fn on(&self, host: Host) -> bool {
        self.hosts.iter().any(|declared| declared.matches(host))
    }

    pub(crate) fn scope(&self) -> RetireScope {
        self.scope.unwrap_or(RetireScope::All)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct Manifest {
    pub manifest_version: u64,
    pub labels: Vec<ManifestLabel>,
    pub retired: Vec<RetiredLabel>,
}

impl Manifest {
    pub(crate) fn active(&self, host: Host) -> impl Iterator<Item = &ManifestLabel> {
        self.labels.iter().filter(move |label| label.on(host))
    }

    pub(crate) fn label(&self, name: &str) -> Option<&ManifestLabel> {
        self.labels.iter().find(|label| label.name == name)
    }

    pub(crate) fn retired_for(&self, host: Host) -> Vec<&RetiredLabel> {
        self.retired.iter().filter(|label| label.on(host)).collect()
    }
}

/// Parse the manifest text; a syntax error is a blocking condition with a printable message.
pub(crate) fn parse_manifest(text: &str) -> Result<Manifest, String> {
    serde_json::from_str(text)
        .map_err(|error| format!("labels manifest is not valid JSON: {error}"))
}

/// Validate every invariant the life-cycle code relies on; an empty list means valid.
pub(crate) fn validate_manifest(manifest: &Manifest) -> Vec<String> {
    let mut problems = Vec::new();
    if manifest.manifest_version == 0 {
        problems.push("manifest_version must be a positive integer".to_string());
    }
    let mut names: Vec<&str> = Vec::new();
    for label in &manifest.labels {
        if label.name.trim().is_empty() {
            problems.push("a label has an empty name".to_string());
        }
        if label.name.chars().any(|character| character.is_control()) {
            problems.push(format!("label {:?} has a control character", label.name));
        }
        if label.name.chars().count() > 50 {
            problems.push(format!(
                "label {:?} is longer than 50 characters (GitHub limit)",
                label.name
            ));
        }
        if names.contains(&label.name.as_str()) {
            problems.push(format!("duplicate label name {:?}", label.name));
        }
        names.push(label.name.as_str());
        if label.color.len() != 6
            || !label
                .color
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            problems.push(format!(
                "label {:?} color {:?} is not six lowercase hex digits",
                label.name, label.color
            ));
        }
        if label.description.trim().is_empty() {
            problems.push(format!("label {:?} has an empty description", label.name));
        }
        if label.description.chars().count() > 100 {
            problems.push(format!(
                "label {:?} description is longer than 100 characters (GitHub limit)",
                label.name
            ));
        }
        if label
            .description
            .chars()
            .any(|character| character.is_control())
        {
            problems.push(format!(
                "label {:?} description has a control character",
                label.name
            ));
        }
        if matches!(label.class, LabelClass::Convention)
            && (label.name.starts_with("stage:")
                || label.name.starts_with("hold:")
                || label.name.starts_with("release:")
                || matches!(
                    label.name.as_str(),
                    "needs-owner" | "blocked" | "paused" | "owner-approved" | "auto-merge"
                ))
        {
            problems.push(format!(
                "label {:?} drives the workflow and must not be class convention",
                label.name
            ));
        }
        if label.hosts.is_empty() {
            problems.push(format!("label {:?} has no hosts", label.name));
        }
        let mut hosts: Vec<LabelHost> = Vec::new();
        for host in &label.hosts {
            if hosts.contains(host) {
                problems.push(format!("label {:?} repeats a host", label.name));
            }
            hosts.push(*host);
        }
    }
    let mut retired_names: Vec<&str> = Vec::new();
    for label in &manifest.retired {
        if label.name.trim().is_empty() {
            problems.push("a retired label has an empty name".to_string());
        }
        if names.contains(&label.name.as_str()) {
            problems.push(format!("retired label {:?} is still active", label.name));
        }
        if retired_names.contains(&label.name.as_str()) {
            problems.push(format!("duplicate retired label name {:?}", label.name));
        }
        retired_names.push(label.name.as_str());
        if !is_version(&label.since) {
            problems.push(format!(
                "retired label {:?} has an invalid since {:?}",
                label.name, label.since
            ));
        }
        if label.hosts.is_empty() {
            problems.push(format!("retired label {:?} has no hosts", label.name));
        }
        let mut hosts: Vec<LabelHost> = Vec::new();
        for host in &label.hosts {
            if hosts.contains(host) {
                problems.push(format!("retired label {:?} repeats a host", label.name));
            }
            hosts.push(*host);
        }
        match label.action {
            RetireAction::Rename | RetireAction::Map => match &label.replaced_by {
                None => problems.push(format!(
                    "retired label {:?} action {} needs replaced_by",
                    label.name,
                    label.action.as_str()
                )),
                Some(target) => match manifest.label(target) {
                    None => problems.push(format!(
                        "retired label {:?} replaced_by {:?} is not an active label",
                        label.name, target
                    )),
                    Some(active) => {
                        if !active.hosts.iter().any(|host| label.hosts.contains(host)) {
                            problems.push(format!(
                                "retired label {:?} and its replacement {:?} share no host",
                                label.name, target
                            ));
                        }
                    }
                },
            },
            RetireAction::Archive | RetireAction::Detach | RetireAction::Delete => {}
        }
        if matches!(label.action, RetireAction::Map | RetireAction::Detach) && label.scope.is_none()
        {
            problems.push(format!(
                "retired label {:?} action {} needs an explicit scope",
                label.name,
                label.action.as_str()
            ));
        }
        if let Some(replacement) = &label.replaced_by {
            if matches!(
                label.action,
                RetireAction::Archive | RetireAction::Detach | RetireAction::Delete
            ) && manifest.label(replacement).is_none()
            {
                problems.push(format!(
                    "retired label {:?} names replaced_by {:?}, which is not an active label",
                    label.name, replacement
                ));
            }
        }
        if let Some(note) = &label.note {
            if note.chars().any(|character| character.is_control()) {
                problems.push(format!(
                    "retired label {:?} note has a control character",
                    label.name
                ));
            }
        }
    }
    problems
}

fn is_version(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty() && part.chars().all(|character| character.is_ascii_digit())
        })
}

/// The single embedded manifest (validated at first use; invalid JSON is a programming error).
pub(crate) fn manifest() -> &'static Manifest {
    static MANIFEST: OnceLock<Manifest> = OnceLock::new();
    MANIFEST.get_or_init(|| {
        let manifest = parse_manifest(MANIFEST_JSON)
            .unwrap_or_else(|error| panic!("embedded labels manifest cannot be parsed: {error}"));
        let problems = validate_manifest(&manifest);
        if !problems.is_empty() {
            panic!(
                "embedded labels manifest is invalid: {}",
                problems.join("; ")
            );
        }
        manifest
    })
}

/// The embedded manifest text (the crate copy the project ships byte-identically).
pub(crate) fn manifest_json() -> &'static str {
    MANIFEST_JSON
}

/// SHA-256 of the embedded manifest bytes (provenance for the provisioning report).
pub(crate) fn manifest_digest() -> String {
    let digest = Sha256::digest(MANIFEST_JSON.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The active labels on one host, in manifest order.
pub(crate) fn active_labels(host: Host) -> Vec<&'static ManifestLabel> {
    manifest().active(host).collect()
}

/// The labels `provision`/the life-cycle audit must create: the manifest set for the host plus a
/// configured gate label that is not part of the manifest (custom `hosting.gate_labels.full_ci`).
pub(crate) fn expected_labels(config: &serde_json::Value, host: Host) -> Vec<ManifestLabel> {
    let mut labels: Vec<ManifestLabel> = active_labels(host).into_iter().cloned().collect();
    let gate = crate::cli::config_string(
        config
            .get("hosting")
            .and_then(|hosting| hosting.get("gate_labels"))
            .and_then(|gate| gate.get("full_ci")),
    );
    let gate = gate.trim();
    if !gate.is_empty() && !labels.iter().any(|label| label.name == gate) {
        labels.push(ManifestLabel {
            name: gate.to_string(),
            color: "5319e7".to_string(),
            description: "Maintainer gate: run the heavy CI lane".to_string(),
            hosts: vec![match host {
                Host::Github => LabelHost::Github,
                Host::Gitea => LabelHost::Gitea,
            }],
            class: LabelClass::Machine,
        });
    }
    labels
}

/// The Gitea branch-protection context for a checker name.
///
/// `workflow.required_checks` holds the checker's names: the aggregate `ci` on GitHub and the full
/// PR-event context on Gitea (references/41-collab-gitea.md §5). A Gitea 28.4 workflow_dispatch run
/// succeeds without writing a commit status, so requiring the dispatch context leaves every PR at
/// "Some required checks are missing"; the PR-event aggregate `ci / ci (pull_request)` is the
/// context that appears. A bare `ci` matches nothing and would block every merge.
pub(crate) fn protection_contexts(checks: &[String]) -> Vec<String> {
    let mut mapped: Vec<String> = Vec::new();
    for name in checks {
        let mapped_name = match name.as_str() {
            "ci" => "ci / ci (pull_request)".to_string(),
            "gate / check" => "gate / check (pull_request_target)".to_string(),
            other => other.to_string(),
        };
        if !mapped.contains(&mapped_name) {
            mapped.push(mapped_name);
        }
    }
    // The aggregate CI job is the merge condition; keep it required even if the config omitted it.
    let required = "ci / ci (pull_request)".to_string();
    if !mapped.contains(&required) {
        mapped.push(required);
    }
    mapped
}

/// The `gh label create` lines in `.github/labels.md` (`grep -E '^gh label create '`).
pub(crate) fn github_label_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.starts_with("gh label create "))
        .map(str::to_string)
        .collect()
}

// --------------------------------------------------------------------------- ordered JSON rendering

/// Minimal insertion-ordered JSON tree, rendered like Python `json.dumps(indent=2)`.
pub(crate) enum Ordered {
    Object(Vec<(&'static str, Ordered)>),
    Array(Vec<Ordered>),
    String(String),
    Bool(bool),
    Int(i64),
}

fn render(value: &Ordered, indent: usize, out: &mut String) {
    match value {
        Ordered::Object(entries) => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            for (index, (key, item)) in entries.iter().enumerate() {
                out.push_str(&" ".repeat(indent + 2));
                out.push_str(&quote(key));
                out.push_str(": ");
                render(item, indent + 2, out);
                if index + 1 < entries.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(indent));
            out.push('}');
        }
        Ordered::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                out.push_str(&" ".repeat(indent + 2));
                render(item, indent + 2, out);
                if index + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(indent));
            out.push(']');
        }
        Ordered::String(text) => out.push_str(&quote(text)),
        Ordered::Bool(boolean) => out.push_str(if *boolean { "true" } else { "false" }),
        Ordered::Int(number) => out.push_str(&number.to_string()),
    }
}

/// Python `json.dumps(value, ensure_ascii=False, indent=2)` for the ordered tree above.
pub(crate) fn pretty(value: &Ordered) -> String {
    let mut out = String::new();
    render(value, 0, &mut out);
    out
}

/// `apply-protection.sh::github_payload` as an ordered tree.
fn github_payload_tree(
    branch: &str,
    codeowners: bool,
    contexts: &[String],
    merge_queue: bool,
) -> Ordered {
    let mut rules = vec![
        Ordered::Object(vec![("type", Ordered::String("deletion".to_string()))]),
        Ordered::Object(vec![(
            "type",
            Ordered::String("non_fast_forward".to_string()),
        )]),
        Ordered::Object(vec![
            ("type", Ordered::String("pull_request".to_string())),
            (
                "parameters",
                Ordered::Object(vec![
                    ("required_approving_review_count", Ordered::Int(0)),
                    ("dismiss_stale_reviews_on_push", Ordered::Bool(true)),
                    ("require_code_owner_review", Ordered::Bool(codeowners)),
                    ("require_last_push_approval", Ordered::Bool(false)),
                    ("required_review_thread_resolution", Ordered::Bool(true)),
                ]),
            ),
        ]),
        Ordered::Object(vec![
            (
                "type",
                Ordered::String("required_status_checks".to_string()),
            ),
            (
                "parameters",
                Ordered::Object(vec![
                    ("strict_required_status_checks_policy", Ordered::Bool(false)),
                    (
                        "required_status_checks",
                        Ordered::Array(
                            contexts
                                .iter()
                                .map(|context| {
                                    Ordered::Object(vec![(
                                        "context",
                                        Ordered::String(context.clone()),
                                    )])
                                })
                                .collect(),
                        ),
                    ),
                ]),
            ),
        ]),
    ];
    if merge_queue {
        rules.push(Ordered::Object(vec![
            ("type", Ordered::String("merge_queue".to_string())),
            (
                "parameters",
                Ordered::Object(vec![
                    ("merge_method", Ordered::String("MERGE".to_string())),
                    ("max_entries_to_build", Ordered::Int(5)),
                    ("min_entries_to_merge", Ordered::Int(1)),
                    ("max_entries_to_merge", Ordered::Int(5)),
                    ("min_entries_to_merge_wait_minutes", Ordered::Int(5)),
                ]),
            ),
        ]));
    }
    Ordered::Object(vec![
        ("name", Ordered::String(branch.to_string())),
        ("target", Ordered::String("branch".to_string())),
        ("enforcement", Ordered::String("active".to_string())),
        (
            "conditions",
            Ordered::Object(vec![(
                "ref_name",
                Ordered::Object(vec![
                    (
                        "include",
                        Ordered::Array(vec![Ordered::String("~DEFAULT_BRANCH".to_string())]),
                    ),
                    ("exclude", Ordered::Array(Vec::new())),
                ]),
            )]),
        ),
        ("rules", Ordered::Array(rules)),
    ])
}

/// `apply-protection.sh::github_payload` with the required-check contexts from the config.
pub(crate) fn github_payload(
    branch: &str,
    codeowners: bool,
    contexts: &[String],
    merge_queue: bool,
) -> String {
    pretty(&github_payload_tree(
        branch,
        codeowners,
        contexts,
        merge_queue,
    ))
}

/// `command_repo` required-check contexts for GitHub: the config's checker names are already the
/// GitHub status contexts; an empty list falls back to the aggregate `ci` the script hardcodes.
pub(crate) fn github_contexts(checks: &[String]) -> Vec<String> {
    let mut contexts: Vec<String> = Vec::new();
    for name in checks {
        if !contexts.contains(name) {
            contexts.push(name.clone());
        }
    }
    if contexts.is_empty() {
        contexts.push("ci".to_string());
    }
    contexts
}

/// `apply-protection.sh::gitea_payload` (merged field set) as an ordered tree.
fn gitea_payload_tree(
    branch: &str,
    codeowners: bool,
    contexts: &[String],
    merge_queue: bool,
) -> Ordered {
    let mut entries = vec![
        ("branch_name", Ordered::String(branch.to_string())),
        ("rule_name", Ordered::String(branch.to_string())),
        ("priority", Ordered::Int(0)),
        ("enable_push", Ordered::Bool(false)),
        ("enable_push_whitelist", Ordered::Bool(false)),
        ("enable_force_push", Ordered::Bool(false)),
        ("enable_force_push_allowlist", Ordered::Bool(false)),
        ("enable_deletion", Ordered::Bool(false)),
        ("enable_status_check", Ordered::Bool(true)),
        (
            "status_check_contexts",
            Ordered::Array(
                contexts
                    .iter()
                    .map(|context| Ordered::String(context.clone()))
                    .collect(),
            ),
        ),
        ("required_approvals", Ordered::Int(0)),
        ("enable_approvals_whitelist", Ordered::Bool(false)),
        ("block_on_rejected_reviews", Ordered::Bool(true)),
        ("block_on_outdated_branch", Ordered::Bool(false)),
        ("dismiss_stale_approvals", Ordered::Bool(true)),
        ("ignore_stale_approvals", Ordered::Bool(false)),
        ("block_on_codeowner_reviews", Ordered::Bool(codeowners)),
        ("require_signed_commits", Ordered::Bool(false)),
    ];
    if merge_queue {
        entries.push(("require_merge_queue", Ordered::Bool(true)));
        entries.push((
            "merge_queue",
            Ordered::Object(vec![
                ("merge_method", Ordered::String("merge".to_string())),
                ("max_entries_to_build", Ordered::Int(5)),
                ("min_entries_to_merge", Ordered::Int(1)),
                ("max_entries_to_merge", Ordered::Int(5)),
                ("min_entries_to_merge_wait_minutes", Ordered::Int(5)),
                ("grouping_strategy", Ordered::String("ALLGREEN".to_string())),
                ("check_response_timeout_minutes", Ordered::Int(60)),
            ]),
        ));
    }
    Ordered::Object(entries)
}

/// `apply-protection.sh::gitea_payload` with the config-derived required contexts.
pub(crate) fn gitea_payload(
    branch: &str,
    codeowners: bool,
    contexts: &[String],
    merge_queue: bool,
) -> String {
    pretty(&gitea_payload_tree(
        branch,
        codeowners,
        contexts,
        merge_queue,
    ))
}

/// The JSON body of one label create (`{"name": …, "color": …, "description": …}`), rendered with
/// Python `json.dumps(body)` spacing.
pub(crate) fn label_body(name: &str, color: &str, description: &str) -> String {
    format!(
        "{{\"name\": {}, \"color\": {}, \"description\": {}}}",
        quote(name),
        quote(color),
        quote(description)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checks(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    #[test]
    fn protection_contexts_match_gitea_provision() {
        assert_eq!(
            protection_contexts(&checks(&["ci"])),
            vec!["ci / ci (pull_request)".to_string()]
        );
        assert_eq!(
            protection_contexts(&checks(&["gate / check"])),
            vec![
                "gate / check (pull_request_target)".to_string(),
                "ci / ci (pull_request)".to_string()
            ]
        );
        assert_eq!(
            protection_contexts(&checks(&["ci / ci (pull_request)", "lint"])),
            vec!["ci / ci (pull_request)".to_string(), "lint".to_string()]
        );
        assert_eq!(
            protection_contexts(&[]),
            vec!["ci / ci (pull_request)".to_string()]
        );
        // Duplicates collapse and `ci` appears once even when it is already mapped.
        assert_eq!(
            protection_contexts(&checks(&["ci", "ci"])),
            vec!["ci / ci (pull_request)".to_string()]
        );
    }

    #[test]
    fn github_contexts_use_the_config_and_fall_back_to_ci() {
        assert_eq!(github_contexts(&checks(&["ci"])), vec!["ci".to_string()]);
        assert_eq!(
            github_contexts(&checks(&["ci", "lint", "ci"])),
            vec!["ci".to_string(), "lint".to_string()]
        );
        assert_eq!(github_contexts(&[]), vec!["ci".to_string()]);
    }

    #[test]
    fn github_payload_matches_apply_protection_rendering() {
        let contexts = checks(&["ci"]);
        assert_eq!(
            github_payload("main", false, &contexts, false),
            r#"{
  "name": "main",
  "target": "branch",
  "enforcement": "active",
  "conditions": {
    "ref_name": {
      "include": [
        "~DEFAULT_BRANCH"
      ],
      "exclude": []
    }
  },
  "rules": [
    {
      "type": "deletion"
    },
    {
      "type": "non_fast_forward"
    },
    {
      "type": "pull_request",
      "parameters": {
        "required_approving_review_count": 0,
        "dismiss_stale_reviews_on_push": true,
        "require_code_owner_review": false,
        "require_last_push_approval": false,
        "required_review_thread_resolution": true
      }
    },
    {
      "type": "required_status_checks",
      "parameters": {
        "strict_required_status_checks_policy": false,
        "required_status_checks": [
          {
            "context": "ci"
          }
        ]
      }
    }
  ]
}"#
        );
        let with_queue = github_payload("main", true, &contexts, true);
        assert!(with_queue.contains("\"type\": \"merge_queue\""));
        assert!(with_queue.contains("\"require_code_owner_review\": true"));
        let payload: serde_json::Value = serde_json::from_str(&with_queue).expect("valid JSON");
        assert_eq!(payload["rules"].as_array().expect("rules").len(), 5);
    }

    #[test]
    fn gitea_payload_covers_the_python_verification_fields() {
        let contexts = protection_contexts(&checks(&["ci"]));
        let payload = gitea_payload("main", false, &contexts, false);
        let value: serde_json::Value = serde_json::from_str(&payload).expect("valid JSON");
        assert_eq!(value["branch_name"], "main");
        assert_eq!(value["enable_push"], false);
        assert_eq!(value["enable_force_push"], false);
        assert_eq!(value["required_approvals"], 0);
        assert_eq!(value["enable_status_check"], true);
        assert_eq!(value["status_check_contexts"][0], "ci / ci (pull_request)");
        assert_eq!(value["enable_deletion"], false);
        assert!(value.get("merge_queue").is_none());
        let with_queue = gitea_payload("main", true, &contexts, true);
        let value: serde_json::Value = serde_json::from_str(&with_queue).expect("valid JSON");
        assert_eq!(value["require_merge_queue"], true);
        assert_eq!(value["merge_queue"]["merge_method"], "merge");
        assert_eq!(value["block_on_codeowner_reviews"], true);
    }

    #[test]
    fn embedded_manifest_is_valid_and_sized_for_both_hosts() {
        let manifest = manifest();
        assert!(
            validate_manifest(manifest).is_empty(),
            "{:?}",
            validate_manifest(manifest)
        );
        assert_eq!(manifest.manifest_version, 1);
        let gitea: Vec<&str> = manifest
            .active(Host::Gitea)
            .map(|label| label.name.as_str())
            .collect();
        let github: Vec<&str> = manifest
            .active(Host::Github)
            .map(|label| label.name.as_str())
            .collect();
        assert_eq!(gitea.len(), 21);
        assert_eq!(github.len(), 20);
        assert_eq!(gitea[0], "stage:backlog");
        assert!(gitea.contains(&"gate:heavy"));
        assert!(!github.contains(&"gate:heavy"));
        for required in [
            "stage:merge-pending",
            "approved-for-ci",
            "dependencies",
            "chore",
        ] {
            assert!(gitea.contains(&required), "missing {required}");
            assert!(github.contains(&required), "missing {required}");
        }
        let digest = manifest_digest();
        assert_eq!(digest.len(), 64);
        assert!(digest
            .chars()
            .all(|character| character.is_ascii_hexdigit()));
        assert_eq!(manifest.retired_for(Host::Github).len(), 4);
        assert_eq!(manifest.retired_for(Host::Gitea).len(), 4);
    }

    #[test]
    fn validators_reject_every_manifest_defect() {
        let base = serde_json::json!({
            "manifest_version": 1,
            "labels": [{
                "name": "stage:backlog", "color": "ededed", "description": "Known, not planned",
                "hosts": ["github", "gitea"], "class": "machine"
            }],
            "retired": []
        });
        let parse =
            |value: serde_json::Value| parse_manifest(&value.to_string()).expect("JSON parses");
        assert!(validate_manifest(&parse(base.clone())).is_empty());

        let mut bad = base.clone();
        bad["labels"][0]["color"] = serde_json::json!("EDEDED");
        assert!(validate_manifest(&parse(bad))
            .iter()
            .any(|p| p.contains("color")));

        let mut bad = base.clone();
        bad["labels"][0]["description"] = serde_json::json!("x".repeat(101));
        assert!(validate_manifest(&parse(bad))
            .iter()
            .any(|p| p.contains("100 characters")));

        let mut bad = base.clone();
        bad["labels"][0]["hosts"] = serde_json::json!([]);
        assert!(validate_manifest(&parse(bad))
            .iter()
            .any(|p| p.contains("no hosts")));

        let mut bad = base.clone();
        bad["labels"] = serde_json::json!([base["labels"][0].clone(), base["labels"][0].clone()]);
        assert!(validate_manifest(&parse(bad))
            .iter()
            .any(|p| p.contains("duplicate label")));

        let mut bad = base.clone();
        bad["retired"] = serde_json::json!([{
            "name": "ready to merge", "since": "2.1.0", "action": "archive",
            "hosts": ["github"]
        }]);
        assert!(validate_manifest(&parse(bad)).is_empty());

        let mut bad = base.clone();
        bad["retired"] = serde_json::json!([{
            "name": "in progress", "since": "2.1", "action": "map",
            "scope": "open", "hosts": ["github"], "replaced_by": "stage:backlog"
        }]);
        assert!(validate_manifest(&parse(bad))
            .iter()
            .any(|p| p.contains("invalid since")));

        let mut bad = base.clone();
        bad["labels"] = serde_json::json!([{
            "name": "stage:backlog", "color": "ededed", "description": "Known, not planned",
            "hosts": ["github"], "class": "machine"
        }]);
        bad["retired"] = serde_json::json!([{
            "name": "in progress", "since": "2.1.0", "action": "map",
            "scope": "open", "hosts": ["gitea"], "replaced_by": "stage:backlog"
        }]);
        assert!(validate_manifest(&parse(bad))
            .iter()
            .any(|p| p.contains("share no host")));

        let mut bad = base.clone();
        bad["retired"] = serde_json::json!([{
            "name": "in progress", "since": "2.1.0", "action": "map",
            "hosts": ["github"], "replaced_by": "stage:backlog"
        }]);
        assert!(validate_manifest(&parse(bad))
            .iter()
            .any(|p| p.contains("explicit scope")));

        let mut bad = base.clone();
        bad["retired"] = serde_json::json!([{
            "name": "in progress", "since": "2.1.0", "action": "map",
            "scope": "open", "hosts": ["github"], "replaced_by": "missing"
        }]);
        assert!(validate_manifest(&parse(bad))
            .iter()
            .any(|p| p.contains("not an active label")));
    }

    #[test]
    fn expected_labels_append_a_custom_gate_label_once() {
        let config = serde_json::json!({"hosting": {"gate_labels": {"full_ci": "gate:custom"}}});
        let labels = expected_labels(&config, Host::Gitea);
        assert_eq!(labels.len(), active_labels(Host::Gitea).len() + 1);
        assert_eq!(
            labels.last().map(|label| label.name.as_str()),
            Some("gate:custom")
        );
        let config = serde_json::json!({"hosting": {"gate_labels": {"full_ci": "gate:heavy"}}});
        assert_eq!(
            expected_labels(&config, Host::Gitea).len(),
            active_labels(Host::Gitea).len()
        );
    }

    #[test]
    fn label_bodies_match_the_templates() {
        let manifest = manifest();
        let first = manifest.label("stage:backlog").expect("stage:backlog");
        assert_eq!(
            label_body(&first.name, &first.color, &first.description),
            "{\"name\": \"stage:backlog\", \"color\": \"ededed\", \"description\": \"Known, not planned\"}"
        );
        assert_eq!(github_label_lines(""), Vec::<String>::new());
        assert_eq!(
            github_label_lines(
                "text\ngh label create \"stage:backlog\" --color ededed --force\n  gh label create x\n"
            ),
            vec!["gh label create \"stage:backlog\" --color ededed --force".to_string()]
        );
    }
}
