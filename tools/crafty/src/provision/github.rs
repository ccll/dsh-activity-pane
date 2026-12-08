//! `provision github`: the `apply-protection.sh` plan and apply path.
//!
//! The printed plan and every step message are the script's byte for byte: host/repository/branch/
//! gate label/mode, the `gh label create` lines from `.github/labels.md`, the ruleset payload with
//! Python's `json.dumps(..., indent=2)` layout, the merge-queue decision, then `1/3 labels`,
//! `2/3 branch protection` and `3/3 verify`. Writes go through `gh api` so the existing `gh` login
//! is the credential; `gh auth status` must pass first.
//!
//! Divergences (also listed in [`crate::provision`]): the script renders a temp payload file and
//! passes `--input FILE` while the port feeds the same payload on stdin (`--input -`); the script
//! filters with `gh api --jq` while the port requests JSON and filters in Rust; the script `eval`s
//! each label line while the port tokenizes it and refuses shell expansions; and the required
//! status-check contexts come from `workflow.required_checks` (default `ci`, identical to the
//! script's hardcoded payload for the shipped config).

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::cli::Outcome;
use crate::host;
use crate::provision::args::MergeQueue;
use crate::provision::labels;
use crate::provision::{codeowners_present, required_checks, Host, Plan};
use crate::pyjson::quote_opt;
use crate::shell::shell_words;
use crate::{EXIT_OK, EXIT_USAGE};

const LABELS_FILE: &str = ".github/labels.md";

pub(crate) fn run(plan: &Plan) -> Outcome {
    let mut stdout = String::new();
    let mut stderr = String::new();
    let codeowners = codeowners_present(Host::Github);
    let labels_text = fs::read_to_string(Path::new(LABELS_FILE)).ok();
    let label_lines = labels_text
        .as_deref()
        .map(labels::github_label_lines)
        .unwrap_or_default();
    let contexts = labels::github_contexts(&required_checks(&plan.config));

    // ---------------------------------------------------------------- plan (always printed)
    stdout.push_str(&format!(
        "host: {}\nrepository: {}\nbranch: {}\ngate label: {}\nmode: {}\n\n",
        plan.host.as_str(),
        plan.slug,
        plan.branch,
        plan.gate_label,
        if plan.dry_run { "dry-run" } else { "apply" }
    ));
    match &labels_text {
        None => stderr.push_str(&format!("skip labels: {LABELS_FILE} is missing\n")),
        Some(_) => {
            stdout.push_str(&format!("labels ({LABELS_FILE}):\n"));
            for line in &label_lines {
                stdout.push_str(&format!("  {line}\n"));
            }
        }
    }
    stdout.push('\n');
    stdout.push_str(&format!(
        "branch protection (github, branch {}):\n",
        plan.branch
    ));
    if codeowners {
        stdout.push_str("  CODEOWNERS present: require_code_owner_review=true\n");
    } else {
        stdout.push_str(
            "  no CODEOWNERS: require_code_owner_review=false (add the file, then re-run)\n",
        );
    }
    if plan.merge_queue != MergeQueue::On {
        stdout.push_str(
            "  merge queue: included only when the repository owner is an Organization \
             (probed on --apply); the rule is\n",
        );
        stdout.push_str(
            "    {\"type\":\"merge_queue\",\"parameters\":{\"merge_method\":\"MERGE\",\
             \"max_entries_to_build\":5,\"min_entries_to_merge\":1,\
             \"max_entries_to_merge\":5,\"min_entries_to_merge_wait_minutes\":5}}\n",
        );
    }
    stdout.push_str("  ruleset payload (without the queue rule):\n");
    let payload_without_queue = labels::github_payload(&plan.branch, codeowners, &contexts, false);
    for line in payload_without_queue.lines() {
        stdout.push_str(&format!("    {line}\n"));
    }
    stdout.push('\n');

    if plan.dry_run {
        stdout
            .push_str("dry-run: nothing was changed. Re-run with --apply as a repository admin.\n");
        return Outcome {
            exit: EXIT_OK,
            stdout,
            stderr,
        };
    }

    // ---------------------------------------------------------------- apply
    if host::which("gh").is_none() {
        stderr.push_str("missing command: gh\n");
        return finish(EXIT_USAGE, stdout, stderr);
    }
    match host::run_command(&["gh".to_string(), "auth".to_string(), "status".to_string()]) {
        Ok(output) if output.code == 0 => {}
        _ => {
            stderr.push_str("gh is not authenticated (run: gh auth login)\n");
            return finish(EXIT_USAGE, stdout, stderr);
        }
    }

    stdout.push_str("1/3 labels\n");
    if labels_text.is_some() {
        for line in &label_lines {
            stdout.push_str(&format!("  + {line}\n"));
            let words = match shell_words(line) {
                Ok(words) if !words.is_empty() => words,
                _ => {
                    stderr.push_str(&format!("  label command failed: {line}\n"));
                    return finish(EXIT_USAGE, stdout, stderr);
                }
            };
            match host::run_command(&words) {
                Ok(output) => {
                    stdout.push_str(&output.stdout);
                    stderr.push_str(&output.stderr);
                    if output.code != 0 {
                        stderr.push_str(&format!("  label command failed: {line}\n"));
                        return finish(EXIT_USAGE, stdout, stderr);
                    }
                }
                Err(_) => {
                    stderr.push_str(&format!("  label command failed: {line}\n"));
                    return finish(EXIT_USAGE, stdout, stderr);
                }
            }
        }
    }

    stdout.push_str("2/3 branch protection\n");
    let owner_kind = gh_api(&[format!("repos/{}", plan.slug)])
        .and_then(|value| {
            value
                .get("owner")
                .and_then(|owner| owner.get("type"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    let queue_enabled = plan.merge_queue != MergeQueue::Off && owner_kind == "Organization";
    if plan.merge_queue != MergeQueue::Off && owner_kind != "Organization" {
        if owner_kind.is_empty() {
            stdout.push_str(
                "  merge queue skipped: could not read the repository owner (check admin rights)\n",
            );
        } else {
            stdout.push_str(&format!(
                "  merge queue skipped: owner type {owner_kind} cannot enable it on GitHub\n"
            ));
        }
    }
    let payload = labels::github_payload(&plan.branch, codeowners, &contexts, queue_enabled);
    let rule_id = gh_api(&[format!("repos/{}/rulesets", plan.slug)])
        .and_then(|value| {
            value.as_array().and_then(|rules| {
                rules
                    .iter()
                    .find(|rule| {
                        rule.get("name").and_then(Value::as_str) == Some(plan.branch.as_str())
                    })
                    .and_then(|rule| rule.get("id"))
                    .map(|value| crate::host::json_value_to_str(Some(value)))
            })
        })
        .filter(|id| !id.is_empty());
    match rule_id {
        Some(id) => {
            let command = vec![
                "gh".to_string(),
                "api".to_string(),
                "--method".to_string(),
                "PATCH".to_string(),
                format!("repos/{}/rulesets/{id}", plan.slug),
                "--input".to_string(),
                "-".to_string(),
            ];
            match host::run_command_with_stdin(&command, Some(&payload)) {
                Ok(output) => {
                    stdout.push_str(&output.stdout);
                    stderr.push_str(&output.stderr);
                    if output.code != 0 {
                        stderr.push_str(
                            "  ruleset update failed: check admin rights and that the repository \
                             rule exists\n",
                        );
                        return finish(EXIT_USAGE, stdout, stderr);
                    }
                }
                Err(_) => {
                    stderr.push_str(
                        "  ruleset update failed: check admin rights and that the repository rule \
                         exists\n",
                    );
                    return finish(EXIT_USAGE, stdout, stderr);
                }
            }
            stdout.push_str(&format!("  updated ruleset {id}\n"));
        }
        None => {
            let command = vec![
                "gh".to_string(),
                "api".to_string(),
                "--method".to_string(),
                "POST".to_string(),
                format!("repos/{}/rulesets", plan.slug),
                "--input".to_string(),
                "-".to_string(),
            ];
            match host::run_command_with_stdin(&command, Some(&payload)) {
                Ok(output) => {
                    stdout.push_str(&output.stdout);
                    stderr.push_str(&output.stderr);
                    if output.code != 0 {
                        stderr.push_str(
                            "  ruleset create failed: check admin rights; a private org repo needs \
                             a plan that supports rulesets\n",
                        );
                        return finish(EXIT_USAGE, stdout, stderr);
                    }
                }
                Err(_) => {
                    stderr.push_str(
                        "  ruleset create failed: check admin rights; a private org repo needs a \
                         plan that supports rulesets\n",
                    );
                    return finish(EXIT_USAGE, stdout, stderr);
                }
            }
            stdout.push_str(&format!("  created ruleset '{}'\n", plan.branch));
        }
    }

    stdout.push_str("3/3 verify\n");
    if let Some(Value::Array(rules)) = gh_api(&[format!("repos/{}/rulesets", plan.slug)]) {
        for rule in rules {
            stdout.push_str(&format!(
                "{{\"name\":{},\"enforcement\":{}}}\n",
                quote_opt(rule.get("name").and_then(Value::as_str)),
                quote_opt(rule.get("enforcement").and_then(Value::as_str))
            ));
        }
    }
    stdout.push_str("  - push a non-draft PR: the required check must be the aggregate 'ci'\n");
    stdout.push_str(&format!(
        "  - a direct push to '{}' must be refused for a non-admin\n",
        plan.branch
    ));
    stdout.push_str("  - merge queue: enqueue a throwaway PR and confirm merge_group runs 'ci'\n");
    stdout.push_str("done\n");
    Outcome {
        exit: EXIT_OK,
        stdout,
        stderr,
    }
}

fn finish(exit: i32, stdout: String, stderr: String) -> Outcome {
    Outcome {
        exit,
        stdout,
        stderr,
    }
}

/// `gh api <path>`: plain JSON, `None` on any failure (the script's `2>/dev/null || true`).
fn gh_api(arguments: &[String]) -> Option<Value> {
    let mut command = vec!["gh".to_string(), "api".to_string()];
    command.extend(arguments.iter().cloned());
    let output = host::run_command(&command).ok()?;
    if output.code != 0 {
        return None;
    }
    let text = crate::pyjson::python_strip(&output.stdout).to_string();
    if text.is_empty() {
        return Some(Value::Object(Default::default()));
    }
    serde_json::from_str(&text).ok()
}
