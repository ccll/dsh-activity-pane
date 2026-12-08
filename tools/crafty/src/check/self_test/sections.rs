//! The per-section self-test assertions (Python `self_test` lines 13..69), split out of
//! `self_test.rs` for readability. Order inside the parent function is the Python order.

use std::path::Path;

use crate::check::config::AGENTS_FILE;
use crate::check::json::Json;
use crate::check::{baseline, config, ledger, pr, state, Problem, Report};
use crate::provision::labels;
use crate::provision::Host;

use super::{
    errors, fixture, info_json, info_strings, load_cfg, read, repo_check, repo_check_cfg,
    repo_check_cfg_menu, warnings, write, write_config, Runner, TempDir,
};

/// Label manifest checks: a valid toolkit manifest and a matching `.github/labels.md` pass; a retired
/// label in the provisioning file, a missing label, colour drift, an invalid manifest and a stale
/// legacy `.gitea/labels.sh` are reported. Negative probes keep the new check live.
pub(super) fn self_test_label_manifest(runner: &mut Runner, root: &Path) {
    fixture(root);
    write(root, labels::MANIFEST_PATH, labels::manifest_json());
    write(root, ".github/labels.md", &labels_markdown());
    let mut cfg = load_cfg(root);
    cfg["workflow"] = serde_json::json!({
        "enabled": true,
        "owners": ["owner"],
        "provisioned": true,
        "required_checks": ["ci"]
    });
    write_config(root, &cfg);
    let clean = repo_check_cfg(root, &cfg);
    if clean
        .errors
        .iter()
        .any(|problem| problem.message.contains("label"))
    {
        runner.fail(format!(
            "a valid label manifest + labels.md should pass, got: {}",
            clean
                .errors
                .iter()
                .filter(|problem| problem.message.contains("label"))
                .map(|problem| problem.message.clone())
                .collect::<Vec<String>>()
                .join("; ")
        ));
    }

    // A missing manifest is a contract error, not a warning.
    let manifest_path = root.join(labels::MANIFEST_PATH);
    let manifest_text = std::fs::read_to_string(&manifest_path).expect("manifest written");
    std::fs::remove_file(&manifest_path).expect("remove manifest");
    runner.expect(
        "label-manifest-missing",
        errors(&repo_check_cfg(root, &cfg)),
        "label manifest is missing",
        true,
    );
    write(root, labels::MANIFEST_PATH, &manifest_text);

    // A retired label must never be provisioned.
    let mut md = labels_markdown();
    md.push_str("gh label create \"in progress\" --color 0e8a16 --description \"old\" --force\n");
    write(root, ".github/labels.md", &md);
    runner.expect(
        "label-retired-provisioned",
        errors(&repo_check_cfg(root, &cfg)),
        "not in the label manifest",
        true,
    );

    // Every active GitHub label must be provisioned.
    write(root, ".github/labels.md", "# empty\n");
    runner.expect(
        "label-missing-view",
        errors(&repo_check_cfg(root, &cfg)),
        "does not provision it",
        true,
    );

    // Colour drift is an error, not a warning.
    let first = labels::manifest()
        .active(Host::Github)
        .next()
        .expect("at least one label");
    let drifted = labels_markdown().replace(&first.color, "ffffff");
    write(root, ".github/labels.md", &drifted);
    runner.expect(
        "label-color-drift",
        errors(&repo_check_cfg(root, &cfg)),
        "color is",
        true,
    );

    // A malformed manifest is reported instead of panicking.
    write(root, labels::MANIFEST_PATH, "{ not json");
    runner.expect(
        "label-manifest-invalid-json",
        errors(&repo_check_cfg(root, &cfg)),
        "label manifest is invalid",
        true,
    );

    // A schema violation (duplicate name) is reported.
    let mut duplicated: serde_json::Value =
        serde_json::from_str(labels::manifest_json()).expect("embedded manifest is JSON");
    let first_label = duplicated["labels"][0].clone();
    duplicated["labels"]
        .as_array_mut()
        .expect("labels")
        .push(first_label);
    write(root, labels::MANIFEST_PATH, &duplicated.to_string());
    runner.expect(
        "label-manifest-duplicate",
        errors(&repo_check_cfg(root, &cfg)),
        "duplicate label name",
        true,
    );

    // A local edit of the framework manifest is visible (the refresh re-renders it).
    let mut edited: serde_json::Value =
        serde_json::from_str(labels::manifest_json()).expect("embedded manifest is JSON");
    edited["labels"][0]["description"] = serde_json::json!("locally edited");
    write(root, labels::MANIFEST_PATH, &edited.to_string());
    write(root, ".github/labels.md", &labels_markdown());
    runner.expect(
        "label-manifest-local-edit",
        warnings(&repo_check_cfg(root, &cfg)),
        "differs from the shipped toolkit",
        true,
    );

    // A leftover 1.x Gitea label script is reported on a Gitea host.
    fixture(root);
    write(root, labels::MANIFEST_PATH, labels::manifest_json());
    write(root, ".gitea/labels.sh", "#!/usr/bin/env bash\n");
    let mut gitea = load_cfg(root);
    gitea["hosting"] = serde_json::json!({"kind": "gitea"});
    gitea["workflow"] = serde_json::json!({
        "enabled": true,
        "owners": ["owner"],
        "provisioned": true,
        "required_checks": ["ci / ci (pull_request)"]
    });
    write_config(root, &gitea);
    runner.expect(
        "label-legacy-gitea-script",
        warnings(&repo_check_cfg(root, &gitea)),
        "legacy .gitea/labels.sh",
        true,
    );
    fixture(root);
}

fn labels_markdown() -> String {
    let mut text = String::from("# Labels\n\n```bash\n");
    for label in labels::manifest().active(Host::Github) {
        text.push_str(&format!(
            "gh label create \"{}\" --color {} --description \"{}\" --force\n",
            label.name, label.color, label.description
        ));
    }
    text.push_str("```\n");
    text
}

// 13. generation state: write, clean re-check, local edits, skill update.
pub(super) fn self_test_state(runner: &mut Runner, root: &Path) {
    let fake_skill = TempDir::new("crafty-fake-skill-");
    let fake = fake_skill.path.as_path();
    std::fs::create_dir_all(fake.join("templates")).expect("create templates");
    std::fs::create_dir_all(fake.join("references")).expect("create references");
    write(fake, "templates/AGENTS.md.tmpl", "template");
    write(fake, "references/00.md", "reference");
    write(fake, "SKILL.md", "---\nname: crafty\ndescription: x\n---\n");
    let mut cfg_state = load_cfg(root);
    cfg_state["framework_skills"] = serde_json::json!(["demo-architecture"]);
    write_config(root, &cfg_state);
    let state_value = state::state_write(root, Some(&load_cfg(root)), Some(fake), Some("9.9.9"))
        .expect("write fixture state");
    let artifacts = state_value
        .get("artifacts")
        .and_then(|value| value.as_object())
        .map(|object| object.len())
        .unwrap_or(0);
    let contract = state_value
        .get("contract")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    if artifacts < 3 || contract.is_empty() {
        runner.fail(format!(
            "state should record artifacts and a contract, got {}",
            state_value
                .get("artifacts")
                .map(|value| format!("{value:?}"))
                .unwrap_or_default()
        ));
    }
    if !state::state_check(root, Some(&load_cfg(root)), Some(fake), false).ok() {
        runner.fail("a freshly written state should check clean".to_string());
    }
    let agents = read(&root.join("AGENTS.md")).unwrap_or_default();
    write(
        root,
        "AGENTS.md",
        &agents.replace(
            "Never skip a test to go green.",
            "Never skip a test to go green. (local)",
        ),
    );
    runner.expect(
        "state-managed-edit",
        warnings(&state::state_check(
            root,
            Some(&load_cfg(root)),
            None,
            false,
        )),
        "modified since crafty wrote it (managed)",
        true,
    );
    runner.expect(
        "repo-mode-managed-edit",
        warnings(&repo_check(root)),
        "crafty-managed block was edited",
        true,
    );
    fixture(root);
    state::state_write(root, Some(&load_cfg(root)), Some(fake), Some("9.9.9"))
        .expect("write fixture state");
    let agents = read(&root.join("AGENTS.md")).unwrap_or_default();
    write(root, "AGENTS.md", &format!("{agents}\n- A local note.\n"));
    let outside = state::state_check(root, Some(&load_cfg(root)), None, false);
    if !outside.warnings.is_empty() {
        runner.fail(format!(
            "an edit outside the block should not warn: {:?}",
            outside.warnings
        ));
    }
    if !info_strings(&outside, "edited_outside_managed_block")
        .iter()
        .any(|path| path == "AGENTS.md")
    {
        runner.fail("an edit outside the block should be reported as info".to_string());
    }
    write(fake, "templates/AGENTS.md.tmpl", "template changed");
    runner.expect(
        "state-contract",
        warnings(&state::state_check(
            root,
            Some(&load_cfg(root)),
            Some(fake),
            false,
        )),
        "the crafty skill changed",
        true,
    );
    let _ = std::fs::remove_file(root.join(".agents/skills/demo-architecture/SKILL.md"));
    runner.expect(
        "state-missing",
        errors(&state::state_check(
            root,
            Some(&load_cfg(root)),
            None,
            false,
        )),
        "recorded by crafty, now missing",
        true,
    );
    fixture(root);
    let mut cfg_state = load_cfg(root);
    cfg_state["framework_skills"] = serde_json::json!(["demo-architecture"]);
    write_config(root, &cfg_state);
    state::state_write(root, Some(&load_cfg(root)), Some(fake), Some("9.9.9"))
        .expect("write fixture state");
    let skill_file = ".agents/skills/demo-architecture/SKILL.md";
    let skill_text = read(&root.join(skill_file)).unwrap_or_default();
    write(
        root,
        skill_file,
        &format!("{skill_text}\n## Local addition\n\nnot a framework rule.\n"),
    );
    runner.expect(
        "state-framework-edit",
        warnings(&state::state_check(
            root,
            Some(&load_cfg(root)),
            None,
            false,
        )),
        "re-renders it from the current template",
        true,
    );
    runner.expect(
        "state-framework-strict",
        errors(&state::state_check(root, Some(&load_cfg(root)), None, true)),
        "re-renders it from the current template",
        true,
    );
    fixture(root);
    let mut cfg_state = load_cfg(root);
    cfg_state["framework_skills"] = serde_json::json!(["demo-architecture"]);
    write_config(root, &cfg_state);
    write(
        root,
        ".agents/skills/demo-custom/SKILL.md",
        concat!(
            "---\nname: demo-custom\ndescription: \"Use when running a project-local procedure.\"\n---\n",
            "# Custom\n\nProject procedure.\n"
        ),
    );
    state::state_write(root, Some(&load_cfg(root)), Some(fake), Some("9.9.9"))
        .expect("write fixture state");
    let custom_file = ".agents/skills/demo-custom/SKILL.md";
    let custom = read(&root.join(custom_file)).unwrap_or_default();
    write(root, custom_file, &format!("{custom}\n- a project edit\n"));
    let project_report = state::state_check(root, Some(&load_cfg(root)), None, false);
    runner.expect_condition(
        "state-project-edit",
        info_strings(&project_report, "project_owned_edits")
            .iter()
            .any(|path| path == custom_file)
            && project_report.warnings.is_empty(),
    );
    let _ = std::fs::remove_dir_all(root.join(".agents/skills/demo-custom"));
    fixture(root);
}

// 14/14b. asset attribution rows.
pub(super) fn self_test_assets(runner: &mut Runner, root: &Path) {
    fixture(root);
    write(root, "assets/logo.svg", "<svg/>");
    write(
        root,
        "ATTRIBUTION.md",
        "| path | origin | licence | date |\n|---|---|---|---|\n| `assets/logo.svg` | original | CC0 | 2026-01-01 |\n",
    );
    let mut cfg3 = load_cfg(root);
    cfg3["assets"] = serde_json::json!({"dirs": ["assets/"], "attribution": "ATTRIBUTION.md"});
    let report = repo_check_cfg(root, &cfg3);
    if !report.errors.is_empty() {
        runner.fail(format!(
            "an attributed asset should pass: {}",
            report
                .errors
                .iter()
                .map(|problem| problem.message.clone())
                .collect::<Vec<String>>()
                .join("; ")
        ));
    }
    write(root, "assets/extra.svg", "<svg/>");
    runner.expect(
        "asset-row",
        errors(&repo_check_cfg(root, &cfg3)),
        "no row in ATTRIBUTION.md",
        true,
    );
    write(root, "assets/logo.svg", "<svg/>");
    write(
        root,
        "ATTRIBUTION.md",
        "| path | origin | licence | date |\n|---|---|---|---|\n| `assets/gone.svg` | original | CC0 | 2026-01-01 |\n",
    );
    runner.expect(
        "asset-stale-row",
        warnings(&repo_check_cfg(root, &cfg3)),
        "points at a file that no longer exists",
        true,
    );
    fixture(root);
    write(root, ".agents/assets/logo.svg", "<svg/>");
    write(
        root,
        "ATTRIBUTION.md",
        "| path | origin | licence | date |\n|---|---|---|---|\n| `.agents/assets/logo.svg` | original | CC0 | 2026-01-01 |\n",
    );
    let mut cfg_dot = load_cfg(root);
    cfg_dot["assets"] =
        serde_json::json!({"dirs": [".agents/assets/"], "attribution": "ATTRIBUTION.md"});
    runner.expect(
        "asset-dot-row",
        errors(&repo_check_cfg(root, &cfg_dot)),
        "no row in ATTRIBUTION.md",
        false,
    );
    write(
        root,
        "ATTRIBUTION.md",
        "| path | origin | licence | date |\n|---|---|---|---|\n",
    );
    runner.expect(
        "asset-dot-missing-row",
        errors(&repo_check_cfg(root, &cfg_dot)),
        "no row in ATTRIBUTION.md",
        true,
    );
    write(
        root,
        "ATTRIBUTION.md",
        "| path | origin | licence | date |\n|---|---|---|---|\n| `.agents/assets/gone.svg` | original | CC0 | 2026-01-01 |\n",
    );
    runner.expect(
        "asset-dot-stale-row",
        warnings(&repo_check_cfg(root, &cfg_dot)),
        "points at a file that no longer exists",
        true,
    );
    let _ = std::fs::remove_dir_all(root.join(".agents/assets"));
    fixture(root);
}

// 15. rule selection: recorded vs written must agree.
pub(super) fn self_test_rules(runner: &mut Runner, root: &Path) {
    fixture(root);
    let mut cfg4 = load_cfg(root);
    cfg4["languages"] = serde_json::json!([{
        "name": "typescript",
        "rules_adopted": ["TS-01"],
        "rules_skipped": [{"id": "TS-04", "reason": "no SSR"}]
    }]);
    runner.expect(
        "rules-no-principles",
        errors(&repo_check_cfg(root, &cfg4)),
        "principles.md",
        true,
    );
    write(
        root,
        "docs/spec/principles.md",
        "# Principles\n\n- **TS-01** strict types — Enforced by: judgment\n",
    );
    write(
        root,
        "docs/spec/README.md",
        concat!(
            "# Spec\n\n| File | Answers |\n|---|---|\n",
            "| `product.md` | what |\n| `architecture.md` | where |\n| `principles.md` | rules |\n"
        ),
    );
    let report = repo_check_cfg(root, &cfg4);
    if !report.errors.is_empty() {
        runner.fail(format!(
            "a consistent rule selection should pass: {}",
            report
                .errors
                .iter()
                .map(|problem| problem.message.clone())
                .collect::<Vec<String>>()
                .join("; ")
        ));
    }
    write(
        root,
        "docs/spec/principles.md",
        "# Principles\n\n- **TS-01** strict types\n- **TS-01** again\n",
    );
    runner.expect(
        "rules-duplicate",
        errors(&repo_check_cfg(root, &cfg4)),
        "listed more than once",
        true,
    );
    write(
        root,
        "docs/spec/principles.md",
        "# Principles\n\n- **TS-04** skipped rule written anyway\n",
    );
    runner.expect(
        "rules-skipped-present",
        errors(&repo_check_cfg(root, &cfg4)),
        "recorded as skipped but was written",
        true,
    );
    write(
        root,
        "docs/spec/principles.md",
        "# Principles\n\n- **nothing**\n",
    );
    runner.expect(
        "rules-adopted-missing",
        errors(&repo_check_cfg(root, &cfg4)),
        "recorded as adopted but appears in neither",
        true,
    );
    let fake_menu = TempDir::new("crafty-menu-");
    std::fs::create_dir_all(fake_menu.path.join("references")).expect("create menu references");
    write(&fake_menu.path, "references/53.md", "| **TS-01** | x |\n");
    let mut cfg5 = load_cfg(root);
    cfg5["languages"] = serde_json::json!([{"name": "typescript", "rules_adopted": ["TS-99"]}]);
    write(
        root,
        "docs/spec/principles.md",
        "# Principles\n\n- **TS-99** rule\n",
    );
    runner.expect(
        "rules-unknown-menu",
        warnings(&repo_check_cfg_menu(root, &cfg5, &fake_menu.path)),
        "not in the current rule menus",
        true,
    );
}

// 16. requirement traceability.
pub(super) fn self_test_traceability(runner: &mut Runner, root: &Path) {
    fixture(root);
    write(
        root,
        "docs/spec/product.md",
        concat!(
            "# Product\n\n| ID | Capability | Acceptance |\n|---|---|---|\n",
            "| R-0001 | do the thing | it works |\n| R-0002 | do the other thing | it works too |\n",
            "| R-042 | legacy three-digit id | still valid |\n"
        ),
    );
    let mut cfg6 = load_cfg(root);
    cfg6["traceability"] = serde_json::json!({"enforce": "error"});
    runner.expect(
        "traceability-missing",
        errors(&repo_check_cfg(root, &cfg6)),
        "R-0001 has no trace outside the spec tree",
        true,
    );
    write(
        root,
        "tests/thing.test.ts",
        "// covers R-0001 and R-042\nit('works', () => {});\n",
    );
    let messages: Vec<String> = repo_check_cfg(root, &cfg6)
        .errors
        .iter()
        .map(|problem| problem.message.clone())
        .collect();
    if messages
        .iter()
        .any(|message| message.contains("R-0001 has no trace"))
    {
        runner.fail("a traced four-digit requirement should stop failing".to_string());
    }
    if messages
        .iter()
        .any(|message| message.contains("R-042 has no trace"))
    {
        runner.fail("a traced three-digit requirement should still be accepted".to_string());
    }
    if !messages
        .iter()
        .any(|message| message.contains("R-0002 has no trace"))
    {
        runner.fail("an untraced requirement should still fail".to_string());
    }
}

// 17/18. a committed secret and skill size/exception handling.
pub(super) fn self_test_secrets_and_sizes(runner: &mut Runner, root: &Path) {
    write(root, "android/key.properties", "storePassword=oops\n");
    runner.expect(
        "secret-file",
        errors(&repo_check(root)),
        "committed secret or signing file",
        true,
    );
    let _ = std::fs::remove_file(root.join("android/key.properties"));
    let skill_path = root.join(".agents/skills/demo-architecture/SKILL.md");
    let skill_text = read(&skill_path).unwrap_or_default();
    write(
        root,
        ".agents/skills/demo-architecture/SKILL.md",
        &format!("{skill_text}\n{}\n", "x".repeat(5200)),
    );
    runner.expect(
        "skill-over-budget",
        warnings(&repo_check(root)),
        "over the 5000-character budget",
        true,
    );
    write(
        root,
        ".agents/skills/demo-architecture/SKILL.md",
        &format!("{skill_text}\n{}\n", "x".repeat(17000)),
    );
    let mut cfg7 = load_cfg(root);
    cfg7["skill_exceptions"] = serde_json::json!([{
        "skill": "demo-architecture",
        "reason": "one trigger needs the whole command table"
    }]);
    write_config(root, &cfg7);
    runner.expect(
        "skill-exception-suppresses-error",
        errors(&repo_check(root)),
        "safety valve",
        false,
    );
    runner.expect(
        "skill-exception-suppresses-warning",
        warnings(&repo_check(root)),
        "over the 5000-character budget",
        false,
    );
    cfg7["skill_exceptions"] = serde_json::json!([{"skill": "demo-architecture"}]);
    write_config(root, &cfg7);
    runner.expect(
        "skill-exception-needs-reason",
        errors(&repo_check(root)),
        "needs a `reason`",
        true,
    );
    fixture(root);
}

// 19-24. load sets, hard rules, checks mismatch, freshness, catalog, nested AGENTS.
pub(super) fn self_test_load_sets_and_rules(runner: &mut Runner, root: &Path) {
    let mut cfg8 = load_cfg(root);
    cfg8["caps"] = serde_json::json!({"task_load": 100});
    cfg8["load_sets"] =
        serde_json::json!([{"task": "change a string", "skills": ["demo-architecture"]}]);
    write_config(root, &cfg8);
    runner.expect(
        "load-set-over-budget",
        errors(&repo_check(root)),
        "over the 100-character task budget",
        true,
    );
    cfg8["caps"] = serde_json::json!({"task_load": 12000});
    cfg8["load_sets"] = serde_json::json!([{"task": "change a string", "skills": []}]);
    write_config(root, &cfg8);
    runner.expect(
        "skill-in-no-load-set",
        warnings(&repo_check(root)),
        "in no load_set",
        true,
    );
    fixture(root);
    let agents = read(&root.join("AGENTS.md")).unwrap_or_default();
    write(
        root,
        "AGENTS.md",
        &agents.replace(
            "1. Never skip a test to go green. — check: `npm run lint`",
            "1. Never skip a test to go green.",
        ),
    );
    runner.expect(
        "hard-rule-untagged",
        errors(&repo_check(root)),
        "has no strength tag",
        true,
    );
    fixture(root);
    let mut cfg9 = load_cfg(root);
    cfg9["checks"]["fast"] = serde_json::json!("npm run test");
    write_config(root, &cfg9);
    runner.expect(
        "checks-mismatch",
        warnings(&repo_check(root)),
        "but .crafty.json checks.fast is",
        true,
    );
    fixture(root);
    write(
        root,
        "docs/reference/why/0001-stack.md",
        "---\nstatus: current\naudience: contributors\nverified: not-a-sha\n---\n# Why\n",
    );
    runner.expect(
        "verified-not-checkable",
        warnings(&repo_check(root)),
        "not `<commit> <YYYY-MM-DD>`",
        true,
    );
    fixture(root);
    write(
        root,
        "docs/reference/why/0001-stack.md",
        "---\nstatus: current\naudience: contributors\ngenerated_by: make nope\n---\n# Why\n",
    );
    runner.expect(
        "generated-by-unknown",
        warnings(&repo_check(root)),
        "cannot be verified here",
        true,
    );
    fixture(root);
    let mut cfg10 = load_cfg(root);
    cfg10["caps"] = serde_json::json!({"catalog": 10});
    write_config(root, &cfg10);
    runner.expect(
        "catalog-budget",
        warnings(&repo_check(root)),
        "skill catalog is",
        true,
    );
    cfg10["caps"] = serde_json::json!({"catalog": 2500, "task_load": 12000});
    cfg10["load_sets"] = serde_json::json!([{
        "task": "big workflow",
        "skills": ["demo-architecture", "demo-architecture", "demo-architecture", "demo-architecture"]
    }]);
    write_config(root, &cfg10);
    runner.expect(
        "load-set-needs-index",
        warnings(&repo_check(root)),
        "gets a short `<slug>-index` skill",
        true,
    );
    fixture(root);
    std::fs::create_dir_all(root.join("packages/api")).expect("create packages/api");
    write(
        root,
        "packages/api/AGENTS.md",
        &format!("# api\n\n{}", "x\n".repeat(90)),
    );
    runner.expect(
        "nested-agents-too-long",
        warnings(&repo_check(root)),
        "nested AGENTS.md is",
        true,
    );
    let _ = std::fs::remove_dir_all(root.join("packages/api"));
}

// 25. PR declarations: default form, spec-change, generated file.
pub(super) fn self_test_pr_defaults(runner: &mut Runner, root: &Path) {
    let base_body = concat!(
        "Fixes #1\n\nSpec change: no\n\nEvidence: npm run lint — 3 passed\n\n",
        "Changes a default: no\n"
    );
    let cfg_required = serde_json::json!({"pr_rules": {"required": ["Changes a default:"]}});
    runner.expect(
        "default-form",
        errors(&pr::pr_check(
            &base_body.replace("Changes a default: no", "Changes a default: maybe"),
            Some(&cfg_required),
            None,
            root,
        )),
        "`Changes a default:` is",
        true,
    );
    let good_default = base_body.replace(
        "Changes a default: no",
        "Changes a default: yes — the line tool starts in arc mode, old behaviour kept behind `arc_draw: false`",
    );
    if !pr::pr_check(&good_default, Some(&cfg_required), None, root)
        .errors
        .is_empty()
    {
        runner.fail("a well-formed `Changes a default: yes` should pass".to_string());
    }
    let spec_body = concat!(
        "Fixes #1\n\nSpec change: yes — docs/spec/architecture.md\n\n",
        "Evidence: ran the tests\n\nChanges a default: no\n"
    );
    runner.expect(
        "spec-change-not-in-pr",
        errors(&pr::pr_check(
            spec_body,
            None,
            Some(&["src/app.ts".to_string()]),
            root,
        )),
        "this PR does not change it",
        true,
    );
    if !pr::pr_check(
        spec_body,
        None,
        Some(&["docs/spec/architecture.md".to_string()]),
        root,
    )
    .errors
    .is_empty()
    {
        runner.fail("`Spec change: yes` on a changed spec file should pass".to_string());
    }
    let cfg_generated = serde_json::json!({"generated_paths": ["docs/features.md"]});
    runner.expect(
        "generated-file-edited",
        errors(&pr::pr_check(
            base_body,
            Some(&cfg_generated),
            Some(&["docs/features.md".to_string()]),
            root,
        )),
        "is generated: regenerate",
        true,
    );
    if !pr::pr_check(
        base_body,
        Some(&cfg_generated),
        Some(&["A\tdocs/features.md".to_string()]),
        root,
    )
    .errors
    .is_empty()
    {
        runner.fail("adding a generated file (A) must be allowed".to_string());
    }
    runner.expect(
        "generated-file-modified",
        errors(&pr::pr_check(
            base_body,
            Some(&cfg_generated),
            Some(&["M\tdocs/features.md".to_string()]),
            root,
        )),
        "is generated: regenerate",
        true,
    );
    runner.expect(
        "generated-file-renamed-out",
        errors(&pr::pr_check(
            base_body,
            Some(&cfg_generated),
            Some(&["R100\tdocs/features.md\tdocs/moved.md".to_string()]),
            root,
        )),
        "is generated: regenerate",
        true,
    );
    let cfg_generated_tree = serde_json::json!({"generated_paths": ["docs/skills/"]});
    let re_vendor_body = format!("{base_body}\nRe-vendor: docs/skills/demo\n");
    if !pr::pr_check(
        &re_vendor_body,
        Some(&cfg_generated_tree),
        Some(&["M\tdocs/skills/demo/SKILL.md".to_string()]),
        root,
    )
    .errors
    .is_empty()
    {
        runner.fail("a declared `Re-vendor:` re-copy must be allowed".to_string());
    }
    runner.expect(
        "generated-revendor-uncovered",
        errors(&pr::pr_check(
            &format!("{base_body}\nRe-vendor: docs/skills/other\n"),
            Some(&cfg_generated_tree),
            Some(&["M\tdocs/skills/demo/SKILL.md".to_string()]),
            root,
        )),
        "is generated: regenerate",
        true,
    );
    runner.expect(
        "generated-revendor-outside-tree",
        errors(&pr::pr_check(
            &format!("{base_body}\nRe-vendor: vendor/thing\n"),
            Some(&cfg_generated_tree),
            Some(&["M\tdocs/skills/demo/SKILL.md".to_string()]),
            root,
        )),
        "is generated: regenerate",
        true,
    );
}

// 26-29. quality contract, quarantine format/expiry, ledger reconciliation, evidence command.
pub(super) fn self_test_quality_and_ledgers(runner: &mut Runner, root: &Path) {
    write(
        root,
        "docs/spec/quality.md",
        "# Quality\n\n> Enforced by: judgment\n\nIt passes.\n",
    );
    runner.expect(
        "quality-missing-contract",
        warnings(&repo_check(root)),
        "quality spec does not state",
        true,
    );
    fixture(root);
    std::fs::create_dir_all(root.join("tests")).expect("create tests");
    write(
        root,
        "tests/QUARANTINED_TESTS",
        "demo_flaky #12 2020-01-01 why\n",
    );
    let mut cfg12 = load_cfg(root);
    cfg12["ledgers"] =
        serde_json::json!({"quarantined": "tests/QUARANTINED_TESTS", "expiry_days": 14});
    write_config(root, &cfg12);
    runner.expect(
        "quarantine-expired",
        errors(&repo_check(root)),
        "quarantine expired",
        true,
    );
    write(root, "tests/QUARANTINED_TESTS", "demo_flaky #12\n");
    runner.expect(
        "quarantine-needs-date",
        errors(&repo_check(root)),
        "needs `<id> <issue> <YYYY-MM-DD>`",
        true,
    );
    fixture(root);
    std::fs::create_dir_all(root.join("tests")).expect("create tests");
    write(
        root,
        "tests/KNOWN_FAILING_TESTS",
        "demo_fixed failure reason\n",
    );
    write(
        root,
        "tests/failing.xml",
        concat!(
            "<testsuite><testcase classname=\"t\" name=\"demo_new\"><failure/></testcase>",
            "<testcase classname=\"t\" name=\"demo_fixed\"/></testsuite>"
        ),
    );
    let mut cfg13 = load_cfg(root);
    cfg13["ledgers"] = serde_json::json!({"known_failing": "tests/KNOWN_FAILING_TESTS"});
    write_config(root, &cfg13);
    let recon = ledger::ledger_check(root, Some(&cfg13), &root.join("tests/failing.xml"));
    runner.expect(
        "ledger-new-failure",
        errors(&recon),
        "not in the known-failing ledger",
        true,
    );
    runner.expect(
        "ledger-fixed-test",
        errors(&recon),
        "listed as known-failing but it passes",
        true,
    );
    let _ = std::fs::remove_dir_all(root.join("tests"));
    fixture(root);
    let mut cfg14 = load_cfg(root);
    cfg14["checks"]["evidence"] = serde_json::json!("make shots");
    write_config(root, &cfg14);
    runner.expect(
        "evidence-unresolvable",
        warnings(&repo_check(root)),
        "checks.evidence",
        true,
    );
    fixture(root);
}

// 30-37. baseline replay, CI wiring, tolerant citations, generated markers, configured paths.
pub(super) fn self_test_baseline_and_ci(runner: &mut Runner, root: &Path) {
    let mut baseline_rep = Report::new();
    baseline_rep.error("a.md", "known break");
    baseline_rep.error("b.md", "new break");
    let mut known = std::collections::BTreeSet::new();
    known.insert(baseline::baseline_key(
        &Problem {
            path: "a.md".to_string(),
            message: "known break".to_string(),
        },
        None,
    ));
    baseline::apply_baseline(
        &mut baseline_rep,
        known,
        std::collections::BTreeSet::new(),
        None,
    );
    runner.expect(
        "baseline-keeps-new",
        errors(&baseline_rep),
        "new break",
        true,
    );
    runner.expect(
        "ci-pr-mode",
        warnings(&repo_check(root)),
        "PR declaration check",
        true,
    );
    runner.expect(
        "ci-aggregate",
        warnings(&repo_check(root)),
        "job named `ci`",
        true,
    );
    let agents = read(&root.join("AGENTS.md")).unwrap_or_default();
    write(
        root,
        "AGENTS.md",
        &format!("{agents}\nRun `./tools/crafty_check.py` first.\n"),
    );
    write(
        root,
        ".agents/skills/README.md",
        "| Skill | When |\n|---|---|\n| demo-architecture | where code goes |\n",
    );
    let tolerant = repo_check(root);
    runner.expect(
        "root-relative-citation",
        errors(&tolerant),
        "does not exist",
        false,
    );
    runner.expect(
        "bare-skill-table",
        errors(&tolerant),
        "table does not list",
        false,
    );
    fixture(root);
    write(
        root,
        "docs/reference/generated/enums.md",
        "<!-- generated by `python3 tools/gen.py`; do not edit. -->\n\n# Enums\n",
    );
    let generated = warnings(&repo_check(root)).to_vec();
    runner.expect(
        "generated-html-marker",
        &generated,
        "no front matter",
        false,
    );
    fixture(root);
    write(
        root,
        "docs/spec/INDEX.md",
        "<!-- generated by `python3 tools/gen.py`; do not edit. -->\n\n# Index\n",
    );
    let generated_spec: Vec<Problem> = warnings(&repo_check(root))
        .iter()
        .filter(|warning| warning.path == "docs/spec/INDEX.md")
        .cloned()
        .collect();
    runner.expect(
        "generated-spec-index",
        &generated_spec,
        "no `Enforced by:`",
        false,
    );
    fixture(root);
    let mut cfg_paths = load_cfg(root);
    cfg_paths["docs"] = serde_json::json!({"spec_index": "AGENTS.md"});
    let external = repo_check_cfg(root, &cfg_paths);
    let external_indexes = info_json(&external, "external_indexes")
        .map(|value| match value {
            Json::Array(items) => items.len(),
            _ => 0,
        })
        .unwrap_or(0);
    if external_indexes == 0 {
        runner.fail(
            "a configured external spec index should be recorded, not checked for completeness"
                .to_string(),
        );
    }
    fixture(root);
    let mut cfg_quality = load_cfg(root);
    cfg_quality["docs"] = serde_json::json!({"quality": "docs/spec/quality-gates.md"});
    write(
        root,
        "docs/spec/quality-gates.md",
        "# Quality\n\noracle: closed form. evidence: `npm run lint`. unverified: none.\n",
    );
    runner.expect(
        "configured-quality",
        warnings(&repo_check_cfg(root, &cfg_quality)),
        "no quality spec",
        false,
    );
    fixture(root);
    let mut warned = Report::new();
    warned.warn("a.md", "known warning");
    warned.warn("b.md", "new warning");
    let mut known_warnings = std::collections::BTreeSet::new();
    known_warnings.insert(baseline::baseline_key(
        &Problem {
            path: "a.md".to_string(),
            message: "known warning".to_string(),
        },
        None,
    ));
    baseline::apply_baseline(
        &mut warned,
        std::collections::BTreeSet::new(),
        known_warnings,
        None,
    );
    runner.expect("baseline-warning", warnings(&warned), "new warning", true);
}

// 39-43. coverage inventory rows and the surface ledger.
pub(super) fn self_test_coverage_probes(runner: &mut Runner, root: &Path) {
    write(
        root,
        "docs/spec/coverage.md",
        concat!(
            "# Coverage\n\n| 风险面 | 不变量 | 层 | 探测器 | 备注 |\n|---|---|---|---|---|\n",
            "| 用户存档 | 旧存档可打开 | check | `npm run test` | |\n",
            "| 默认值 | 变更需 owner | declare | PR 行 `Changes a default:` | |\n",
            "| 手感 | 难度不突变 | judge | 设计评审清单 | |\n",
            "| 遥测 | 无 PII | accept | 本版本不上遥测 | |\n"
        ),
    );
    let coverage_warnings: Vec<String> = warnings(&repo_check(root))
        .iter()
        .map(|problem| problem.message.clone())
        .collect();
    if coverage_warnings
        .iter()
        .any(|message| message.contains("coverage row"))
    {
        runner.fail(format!(
            "a well-formed coverage row should pass: {}",
            coverage_warnings.join("; ")
        ));
    }
    write(
        root,
        "docs/spec/coverage.md",
        concat!(
            "# Coverage\n\n| 风险面 | 不变量 | 层 | 探测器 | 备注 |\n|---|---|---|---|---|\n",
            "| 遥测 | 无 PII | | | |\n"
        ),
    );
    runner.expect(
        "coverage-no-tier",
        warnings(&repo_check(root)),
        "has no tier",
        true,
    );
    write(
        root,
        "docs/spec/coverage.md",
        concat!(
            "# Coverage\n\n| 风险面 | 不变量 | 层 | 探测器 | 备注 |\n|---|---|---|---|---|\n",
            "| 存档 | 可打开 | check | `npm run nope` | |\n"
        ),
    );
    runner.expect(
        "coverage-check-command",
        warnings(&repo_check(root)),
        "none of its commands resolves",
        true,
    );
    write(
        root,
        "docs/spec/coverage.md",
        concat!(
            "# Coverage\n\n| 风险面 | 不变量 | 层 | 探测器 | 备注 |\n|---|---|---|---|---|\n",
            "| 遥测 | 无 PII | accept | | |\n"
        ),
    );
    runner.expect(
        "coverage-accept-reason",
        warnings(&repo_check(root)),
        "accepts the risk without a reason",
        true,
    );
    fixture(root);
    let mut cfg_surfaces = load_cfg(root);
    cfg_surfaces["coverage"] = serde_json::json!({
        "surfaces_command": "npm run lint",
        "surfaces_ledger": "docs/spec/surfaces.txt"
    });
    write(
        root,
        "docs/spec/surfaces.txt",
        "save_format  covered_by: INV-3\n",
    );
    runner.expect(
        "surface-ledger-format",
        warnings(&repo_check_cfg(root, &cfg_surfaces)),
        "has no `covered_by:`",
        false,
    );
    write(
        root,
        "docs/spec/surfaces.txt",
        "save_format  covered_by: INV-3\nconfig.theme  no mapping\n",
    );
    runner.expect(
        "surface-ledger-missing",
        warnings(&repo_check_cfg(root, &cfg_surfaces)),
        "has no `covered_by:`",
        true,
    );
    fixture(root);
}

// 38-48. hard-rule tables, coverage, naming grammar, secrets, skill README links.
pub(super) fn self_test_citations(runner: &mut Runner, root: &Path) {
    let table_agents = replace_hard_rules_section(
        &read(&root.join("AGENTS.md")).unwrap_or_default(),
        concat!(
            "## Hard rules\n\n| # | Rule | Enforcer |\n|---|---|---|\n",
            "| 1 | Never skip a test | `npm run lint` |\n",
            "| 2 | A gate change needs the owner | review |\n"
        ),
    );
    write(root, "AGENTS.md", &table_agents);
    let table_report = repo_check(root);
    runner.expect(
        "hard-rule-table",
        warnings(&table_report),
        "no numbered",
        false,
    );
    runner.expect(
        "hard-rule-table",
        errors(&table_report),
        "has no strength tag",
        false,
    );
    write(
        root,
        "AGENTS.md",
        &table_agents.replace("| review |", "| |"),
    );
    runner.expect(
        "hard-rule-table-enforcer",
        warnings(&repo_check(root)),
        "names no enforcer",
        true,
    );
    fixture(root);
    write(
        root,
        "CONTRIBUTING.md",
        concat!(
            "# Contributing\n\n- `N/A`\n- `tasks/T-nnn-slug.md`\n- `R-ID/AC-nn`\n",
            "- `origin/main`\n- `:3333/health/ready`\n- `capacity/current`\n",
            "- `diagnostics/failure.env`\n"
        ),
    );
    let citation_errors: Vec<Problem> = repo_check(root)
        .errors
        .into_iter()
        .filter(|problem| problem.message.contains("does not exist"))
        .collect();
    if !citation_errors.is_empty() {
        runner.fail(format!(
            "naming grammar and runtime paths should not be citations: {}",
            citation_errors
                .iter()
                .take(3)
                .map(|problem| problem.message.clone())
                .collect::<Vec<String>>()
                .join("; ")
        ));
    }
    write(
        root,
        "docs/README.md",
        "# Docs\n\n- [rationale](../RATIONALE.md)\n",
    );
    runner.expect(
        "citation-real-dangling",
        errors(&repo_check(root)),
        "../RATIONALE.md` does not exist",
        true,
    );
    write(root, ".env.example", "API_URL=\n");
    write(
        root,
        "test/fixtures/imap-test-ca.pem",
        "-----BEGIN CERTIFICATE-----\n",
    );
    let secret_report = repo_check(root);
    if secret_report
        .errors
        .iter()
        .any(|problem| problem.path == ".env.example")
    {
        runner.fail(".env.example is a template, not a committed secret".to_string());
    }
    if secret_report
        .warnings
        .iter()
        .any(|problem| problem.path.contains("imap-test-ca.pem"))
    {
        runner.fail("test fixture certificates should not warn as key-like files".to_string());
    }
    let _ = std::fs::remove_file(root.join(".env.example"));
    let _ = std::fs::remove_dir_all(root.join("test"));
    write(
        root,
        ".agents/skills/README.md",
        concat!(
            "# Skills\n\n| Skill | Loads when |\n|---|---|\n",
            "| [demo-architecture](.agents/skills/demo-architecture/SKILL.md) | where code goes |\n",
            "| [demo-testing](.agents/skills/demo-testing/SKILL.md) | a test task |\n",
            "| [demo-ship-change](.agents/skills/demo-ship-change/SKILL.md) | a ship task |\n"
        ),
    );
    runner.expect(
        "skill-readme-root-link",
        errors(&repo_check(root)),
        "table does not list",
        false,
    );
    let legacy = replace_hard_rules_section(
        &read(&root.join("AGENTS.md")).unwrap_or_default(),
        concat!(
            "## 硬规则（括号内是执行者）\n\n",
            "- Never skip a test（`npm run lint`）\n",
            "- A gate change needs the owner（review）\n\n"
        ),
    );
    write(root, "AGENTS.md", &legacy);
    let legacy_report = repo_check(root);
    runner.expect(
        "hard-rules-legacy-bullets",
        warnings(&legacy_report),
        "hard rules are a bullet list",
        true,
    );
    if legacy_report
        .warnings
        .iter()
        .any(|problem| problem.message.contains("states no hard rule"))
    {
        runner.fail(
            "a Chinese bullet hard-rule section should not read as 'no hard rule'".to_string(),
        );
    }
    if legacy_report
        .errors
        .iter()
        .any(|problem| problem.message.contains("has no strength tag"))
    {
        runner
            .fail("legacy bullet rules should be a model warning, not per-rule errors".to_string());
    }
}

// 49-54. missing config, baseline write/replay, docs tree disabled, unmodelled CI, hook gates.
pub(super) fn self_test_misc(runner: &mut Runner, root: &Path) {
    fixture(root);
    let _ = std::fs::remove_file(root.join(".crafty.json"));
    let missing = repo_check(root);
    let count = missing
        .warnings
        .iter()
        .filter(|problem| problem.message.contains(".crafty.json is missing"))
        .count();
    if count != 1 {
        runner.fail(format!(
            "missing .crafty.json should be reported once, got {count}"
        ));
    }
    if missing
        .errors
        .iter()
        .any(|problem| problem.message.contains("checks.agents is missing"))
    {
        runner.fail("a missing config should not also error on checks.agents".to_string());
    }
    fixture(root);
    let report = repo_check(root);
    let target = root.join(".crafty/baseline.json");
    baseline::write_baseline(&report, &target, Some(root)).expect("write fixture baseline");
    if !target.is_file() {
        runner.fail("--write-baseline should create the .crafty/ directory".to_string());
    }
    let mut portable = Report::new();
    portable.error(
        crate::check::text::path_string(&root.join("AGENTS.md")),
        "known break",
    );
    baseline::write_baseline(&portable, &target, Some(root)).expect("write fixture baseline");
    let mut replay = Report::new();
    replay.error("AGENTS.md", "known break");
    baseline::replay(&mut replay, &target, Some(root));
    if !replay.errors.is_empty() {
        runner.fail("a baseline key should be relative to the checkout, not absolute".to_string());
    }
    let missing_baseline = crate::check::execute(&[
        "--root".to_string(),
        crate::check::text::path_string(root),
        "--baseline".to_string(),
        crate::check::text::path_string(&root.join("nope.json")),
    ]);
    // Python's self-test calls `main(["--baseline", ...])`, which prints the usage error to
    // stderr; the port reproduces that line (the harness normalises the scratch-directory path).
    eprint!("{}", missing_baseline.stderr);
    if missing_baseline.exit != 2 {
        runner
            .fail("a missing baseline file should be a usage error, not a silent pass".to_string());
    }
    if !missing_baseline.stderr.contains("baseline")
        || !missing_baseline.stderr.contains("does not exist")
    {
        runner.fail(format!(
            "the missing-baseline self-test call should print the Python usage error, got: {:?}",
            missing_baseline.stderr
        ));
    }
    let mut cfg_tree = load_cfg(root);
    cfg_tree["docs"] = serde_json::json!({"spec_tree": "", "decisions": ""});
    write_config(root, &cfg_tree);
    runner.expect(
        "docs-tree-disabled",
        warnings(&repo_check_cfg(root, &cfg_tree)),
        "normative tree is missing",
        false,
    );
    fixture(root);
    let mut cfg_drone = load_cfg(root);
    cfg_drone["hosting"] = serde_json::json!({"kind": "gitea"});
    write_config(root, &cfg_drone);
    let _ = std::fs::remove_dir_all(root.join(".github"));
    write(root, ".drone.jsonnet", "local pipeline = {}\n");
    let drone = repo_check(root);
    runner.expect(
        "ci-unmodelled-host",
        warnings(&drone),
        "are not modelled",
        true,
    );
    if drone
        .warnings
        .iter()
        .any(|problem| problem.message.contains("no workflow files were found"))
    {
        runner.fail("an unmodelled CI host should not read as a missing workflow".to_string());
    }
    write(
        root,
        ".githooks/pre-commit",
        "#!/bin/sh\npython3 tools/crafty_check.py\n",
    );
    let hook = repo_check(root);
    if hook
        .warnings
        .iter()
        .any(|problem| problem.message.contains("no workflow runs"))
    {
        runner.fail("a hook-based gate should count as a gate".to_string());
    }
    let gate_kind = hook
        .info
        .iter()
        .find(|(name, _)| name == "gate_kind")
        .and_then(|(_, value)| match value {
            Json::String(text) => Some(text.clone()),
            _ => None,
        });
    if gate_kind.as_deref() != Some("hooks") {
        runner.fail("the hook gate should be recorded in info.gate_kind".to_string());
    }
    write(
        root,
        "docs/spec/coverage.md",
        "# Coverage\n\n| 风险面 | 不变量 | 层 | 探测器 | 备注 |\n|---|---|---|---|---|\n",
    );
    runner.expect(
        "coverage-no-rows",
        warnings(&repo_check(root)),
        "has no rows",
        true,
    );
    fixture(root);
    let mut cfg_retired = load_cfg(root);
    cfg_retired["mode"] = serde_json::json!("replace");
    cfg_retired["frameworks"] = serde_json::json!([{
        "name": "AgentMap",
        "mode": "replace",
        "decision": "ADR-0001",
        "archive": "docs/reference/archive/agentmap",
        "retired": true,
        "paths": ["CONTRIBUTING.md"]
    }]);
    write_config(root, &cfg_retired);
    runner.expect(
        "framework-retired-leftover",
        warnings(&repo_check_cfg(root, &cfg_retired)),
        "still exists",
        true,
    );
    cfg_retired["mode"] = serde_json::json!("migrate");
    write_config(root, &cfg_retired);
    runner.expect(
        "framework-mode-invalid",
        errors(&repo_check_cfg(root, &cfg_retired)),
        "is not one of",
        true,
    );
    fixture(root);
    write(
        root,
        "docs/reference/archive/agentmap/PRD.md",
        "# 旧需求\n\n见 [旧方案](SOLUTION.md) 与 `R-01-001`。\n",
    );
    let archived = repo_check(root);
    let mut combined = archived.errors.clone();
    combined.extend(archived.warnings.clone());
    runner.expect("archive-skip", &combined, "docs/reference/archive/", false);
    write(
        root,
        "docs/reference/archive/agentmap/AGENTS.md",
        &format!(
            "# 旧全局层\n\n{}",
            (0..120)
                .map(|number| format!("- 旧规则 {number}"))
                .collect::<Vec<String>>()
                .join("\n")
        ),
    );
    runner.expect(
        "archive-nested-agents",
        warnings(&repo_check(root)),
        "nested AGENTS.md",
        false,
    );
    fixture(root);
    write(root, "data/blueprint/blueprint.json", "{}");
    let agents = read(&root.join("AGENTS.md")).unwrap_or_default();
    write(
        root,
        "AGENTS.md",
        &format!("{agents}\nInventory snapshots live in `data/inventory/`.\n"),
    );
    runner.expect(
        "runtime-citation",
        errors(&repo_check(root)),
        "`data/inventory/` does not exist",
        true,
    );
    let mut cfg_rt = load_cfg(root);
    cfg_rt["docs"] = serde_json::json!({"runtime_paths": ["data/"]});
    write_config(root, &cfg_rt);
    let runtime_report = repo_check(root);
    if runtime_report
        .errors
        .iter()
        .any(|problem| problem.message.contains("data/inventory/"))
    {
        runner.fail("runtime_paths should tolerate a runtime-only citation".to_string());
    }
    let runtime_citations = runtime_report
        .info
        .iter()
        .find(|(name, _)| name == "runtime_citations")
        .and_then(|(_, value)| match value {
            Json::Int(number) => Some(*number),
            _ => None,
        });
    if runtime_citations != Some(1) {
        runner.fail("runtime citations should be counted in info.runtime_citations".to_string());
    }
    cfg_rt["docs"]["runtime_paths"] = serde_json::json!(["/var/data/"]);
    write_config(root, &cfg_rt);
    runner.expect(
        "runtime-absolute",
        warnings(&repo_check(root)),
        "is absolute",
        true,
    );
    fixture(root);
}

// 55-58. retired frameworks, archive history, runtime paths, change records.
pub(super) fn self_test_coverage_records(runner: &mut Runner, root: &Path) {
    let mut cfg_rec = load_cfg(root);
    cfg_rec["records"] = serde_json::json!({
        "changes": "docs/reference/changes",
        "receipts": "docs/reference/receipts"
    });
    write_config(root, &cfg_rec);
    write(
        root,
        "docs/reference/changes/2026-01-01-demo.md",
        concat!(
            "---\nscope: host\nstatus: done\ndate: 2026-01-01\n---\n# Demo\n\n",
            "## 影响面\nx\n\n## 回滚\ny\n\n## 验证\nz\n"
        ),
    );
    write(
        root,
        "docs/reference/receipts/2026-01-01-demo.md",
        "---\ndate: 2026-01-01\nstatus: frozen\n---\n# Receipt\n\n证据: pnpm test\n",
    );
    let records_ok = repo_check(root);
    let record_counts = info_json(&records_ok, "records").map(|value| match value {
        Json::Object(entries) => entries
            .iter()
            .map(|(key, value)| match value {
                Json::Int(number) => (key.clone(), *number),
                _ => (key.clone(), -1),
            })
            .collect::<Vec<(String, i64)>>(),
        _ => Vec::new(),
    });
    let expected_counts = vec![("changes".to_string(), 2), ("receipts".to_string(), 2)];
    if record_counts.as_deref() != Some(expected_counts.as_slice()) {
        runner.fail("valid change record and receipt should be counted".to_string());
    }
    if records_ok
        .errors
        .iter()
        .any(|problem| problem.message.contains("change record"))
    {
        runner.fail("a complete host-scope change record should pass".to_string());
    }
    runner.expect(
        "record-front-matter-not-freshness",
        warnings(&records_ok),
        "no `verified:` commit/date",
        false,
    );
    write(
        root,
        "docs/reference/changes/2026-01-05-nofront.md",
        "# No front matter\n",
    );
    runner.expect(
        "record-front-matter-not-missing",
        warnings(&repo_check(root)),
        "no front matter",
        true,
    );
    runner.expect(
        "change-record-no-front-matter",
        errors(&repo_check(root)),
        "no front matter",
        true,
    );
    let _ = std::fs::remove_file(root.join("docs/reference/changes/2026-01-05-nofront.md"));
    write(
        root,
        "docs/reference/receipts/2026-01-06-mismatch.md",
        "---\ndate: 2026-01-07\nstatus: frozen\n---\n# x\n\n证据: y\n",
    );
    runner.expect(
        "receipt-date-mismatch",
        errors(&repo_check(root)),
        "does not match the filename date",
        true,
    );
    let _ = std::fs::remove_file(root.join("docs/reference/receipts/2026-01-06-mismatch.md"));
    write(
        root,
        "docs/reference/why/0002-plain.md",
        "---\nstatus: current\naudience: contributors\n---\n# Plain\n",
    );
    runner.expect(
        "reference-freshness-still-enforced",
        warnings(&repo_check(root)),
        "no `verified:` commit/date",
        true,
    );
    let _ = std::fs::remove_file(root.join("docs/reference/why/0002-plain.md"));
    write(
        root,
        "docs/reference/changes/2026-01-02-bad.md",
        concat!(
            "---\nscope: host\nstatus: done\ndate: 2026-01-02\n---\n# Bad\n\n",
            "## 影响面\nx\n\n## 验证\nz\n"
        ),
    );
    runner.expect(
        "change-record-host-sections",
        errors(&repo_check(root)),
        "no `回滚/rollback` section",
        true,
    );
    write(
        root,
        "docs/reference/changes/2026-01-03-bad.md",
        "---\nscope: host-wide\nstatus: planned\ndate: 2026-01-03\n---\n# Worse\n",
    );
    runner.expect(
        "change-record-scope",
        errors(&repo_check(root)),
        "is not docs/service/host",
        true,
    );
    write(
        root,
        "docs/reference/receipts/bad-name.md",
        "---\ndate: 2026-01-04\nstatus: frozen\n---\n# Nope\n\n证据: x\n",
    );
    runner.expect(
        "receipt-name",
        errors(&repo_check(root)),
        "receipt name must be",
        true,
    );
    fixture(root);
}

// 59-66. two-segment requirement IDs, legacy tier, check wiring, toolchains, headings, duplicates,
// load-set read-first.
pub(super) fn self_test_headings_and_frameworks(runner: &mut Runner, root: &Path) {
    write(
        root,
        "docs/spec/product.md",
        "# Product\n\n> Enforced by: judgment\n\n| R-01-001 | demo | ok |\n",
    );
    runner.expect(
        "trace-two-segment-missing",
        warnings(&repo_check(root)),
        "R-01-001 has no trace",
        true,
    );
    write(root, "test/two-segment.test.mjs", "// R-01-001/AC-01\n");
    let traced = repo_check(root);
    let requirements = traced
        .info
        .iter()
        .find(|(name, _)| name == "requirements")
        .and_then(|(_, value)| match value {
            Json::String(text) => Some(text.clone()),
            _ => None,
        });
    if requirements.as_deref() != Some("1/1 traced") {
        runner.fail("two-segment requirement IDs should be traced".to_string());
    }
    fixture(root);
    let mut cfg_legacy = load_cfg(root);
    cfg_legacy["tier"] = serde_json::json!("L1");
    write_config(root, &cfg_legacy);
    runner.expect(
        "legacy-tier",
        warnings(&repo_check(root)),
        "`tier` was removed",
        true,
    );
    fixture(root);
    write(root, "Cargo.toml", "[package]\nname = \"demo\"\n");
    let agents = read(&root.join("AGENTS.md")).unwrap_or_default();
    let agents = agents.replace(
        "— check: `npm run lint`",
        "— check: `cargo clippy -- -D warnings`",
    );
    write(root, "AGENTS.md", &agents);
    let unwired = repo_check(root);
    runner.expect(
        "check-rule-unwired",
        warnings(&unwired),
        "no configured lane runs",
        true,
    );
    let agents_warnings: Vec<Problem> = unwired
        .warnings
        .iter()
        .filter(|problem| problem.path == AGENTS_FILE)
        .cloned()
        .collect();
    runner.expect(
        "check-rule-unwired",
        &agents_warnings,
        "cannot be verified",
        false,
    );
    let mut cfg_wired = load_cfg(root);
    cfg_wired["checks"]["require_wired"] = serde_json::json!("error");
    write_config(root, &cfg_wired);
    runner.expect(
        "check-rule-unwired-error",
        errors(&repo_check(root)),
        "no configured lane runs",
        true,
    );
    let agents = read(&root.join("AGENTS.md")).unwrap_or_default();
    let agents = agents.replace(
        "— check: `cargo clippy -- -D warnings`",
        "— check: `npm run lint`, `cargo clippy -- -D warnings`",
    );
    write(root, "AGENTS.md", &agents);
    runner.expect(
        "check-rule-partially-wired",
        errors(&repo_check(root)),
        "no configured lane runs `cargo clippy",
        true,
    );
    fixture(root);
    write(root, "Cargo.toml", "[package]\nname = \"demo\"\n");
    if config::command_resolves(root, "cargo clippy -- -D warnings", None) != Some(true) {
        runner.fail("a Cargo.toml should make `cargo` commands verifiable".to_string());
    }
    write(root, "pyproject.toml", "[project]\nname = \"demo\"\n");
    if config::command_resolves(root, "pytest -x", None) != Some(true) {
        runner.fail("a pyproject.toml should make `pytest` verifiable".to_string());
    }
    if config::command_resolves(root, "frobnicate --now", None).is_some() {
        runner.fail("an unknown tool should stay unverifiable, not pass".to_string());
    }
    let _ = std::fs::remove_file(root.join("Cargo.toml"));
    let _ = std::fs::remove_file(root.join("pyproject.toml"));
    fixture(root);
    let spec_readme = root.join("docs/spec/README.md");
    let spec_text = read(&spec_readme).unwrap_or_default();
    write(
        root,
        "docs/spec/README.md",
        &spec_text.replace("## 权威顺序", "## 概览"),
    );
    runner.expect(
        "authority-missing",
        warnings(&repo_check(root)),
        "no authority-order section",
        true,
    );
    write(
        root,
        "docs/spec/README.md",
        &spec_text.replace(
            "6. `docs/reference/` 永不优先；与本目录冲突时它已经过期",
            "6. 其余略",
        ),
    );
    runner.expect(
        "authority-incomplete",
        warnings(&repo_check(root)),
        "does not say `docs/reference/` never",
        true,
    );
    write(root, "docs/spec/README.md", &spec_text);
    runner.expect(
        "authority-present",
        warnings(&repo_check(root)),
        "authority-order",
        false,
    );
    fixture(root);
    let why = root.join("docs/reference/why/0001-stack.md");
    let why_text = read(&why).unwrap_or_default();
    write(
        root,
        "docs/reference/why/0001-stack.md",
        &format!("{why_text}\nAgents must never change the schema.\n"),
    );
    runner.expect(
        "reference-constraint",
        warnings(&repo_check(root)),
        "states an agent-facing constraint",
        true,
    );
    write(
        root,
        "docs/reference/why/0001-stack.md",
        &format!("{why_text}\nWe chose the integer form because it is exact.\n"),
    );
    runner.expect(
        "reference-constraint",
        warnings(&repo_check(root)),
        "states an agent-facing constraint",
        false,
    );
    fixture(root);
    let principles =
        "# Principles\n\n- **TS-01** Never skip a test to go green — Enforced by: `npm run lint`\n";
    write(root, "docs/spec/principles.md", principles);
    let readme = read(&root.join("docs/spec/README.md")).unwrap_or_default();
    write(
        root,
        "docs/spec/README.md",
        &format!("{readme}\n| `principles.md` | rules |\n"),
    );
    runner.expect(
        "duplicate-rule",
        warnings(&repo_check(root)),
        "duplicates a line in docs/spec/principles.md",
        true,
    );
    write(
        root,
        "docs/spec/principles.md",
        &principles.replace(
            "Never skip a test to go green",
            "Run the tests before every commit",
        ),
    );
    runner.expect(
        "duplicate-rule",
        warnings(&repo_check(root)),
        "duplicates a line",
        false,
    );
    fixture(root);
    let mut cfg_ld = load_cfg(root);
    if let Some(object) = cfg_ld.as_object_mut() {
        object.remove("load_sets");
    }
    write_config(root, &cfg_ld);
    runner.expect(
        "load-sets-empty",
        warnings(&repo_check(root)),
        "no `load_sets`",
        true,
    );
    cfg_ld["load_sets"] =
        serde_json::json!([{"task": "place a change", "skills": ["demo-architecture"]}]);
    write_config(root, &cfg_ld);
    runner.expect(
        "read-first-unbound",
        warnings(&repo_check(root)),
        "`Read first` cites",
        true,
    );
    cfg_ld["load_sets"][0]["specs"] = serde_json::json!(["docs/spec/architecture.md"]);
    write_config(root, &cfg_ld);
    runner.expect(
        "read-first-bound",
        warnings(&repo_check(root)),
        "`Read first` cites",
        false,
    );
    fixture(root);
}

// 67-69. 2.0 setup/legacy config, require_wired value, malformed checks block.
pub(super) fn self_test_final(runner: &mut Runner, root: &Path) {
    let mut cfg_wf = load_cfg(root);
    cfg_wf["workflow"] = serde_json::json!({
        "enabled": true,
        "roles": ["planner", "reviewer", "implementer", "verifier", "integrator"],
        "actors": {"planner": ["demo-planner"]},
        "owners": ["owner-login"]
    });
    cfg_wf["agent_runtime"] = serde_json::json!({
        "mode": "actions",
        "command": "python3 tools/agent_runtime.py",
        "secrets": ["CRAFTY_PLANNER_TOKEN"],
        "role_secrets": {"planner": "CRAFTY_PLANNER_TOKEN"}
    });
    write_config(root, &cfg_wf);
    runner.expect(
        "workflow-actors-legacy",
        errors(&repo_check(root)),
        "workflow.actors is legacy",
        true,
    );
    runner.expect(
        "workflow-role-secrets-legacy",
        errors(&repo_check(root)),
        "agent_runtime.role_secrets is legacy",
        true,
    );
    if let Some(workflow) = cfg_wf["workflow"].as_object_mut() {
        workflow.remove("actors");
    }
    if let Some(runtime) = cfg_wf["agent_runtime"].as_object_mut() {
        runtime.remove("role_secrets");
    }
    cfg_wf["agent_runtime"]["secrets"] = serde_json::json!(["CRAFTY_AGENT_API_KEY"]);
    cfg_wf["workflow"]["provisioned"] = serde_json::json!(true);
    write_config(root, &cfg_wf);
    runner.expect(
        "workflow-provisioned",
        warnings(&repo_check(root)),
        "workflow.provisioned is not true",
        false,
    );
    fixture(root);
    let mut cfg_mode = load_cfg(root);
    cfg_mode["checks"]["require_wired"] = serde_json::json!("sometimes");
    write_config(root, &cfg_mode);
    runner.expect(
        "require-wired-value",
        warnings(&repo_check(root)),
        "must be `warn` or `error`",
        true,
    );
    fixture(root);
    let mut cfg_bad_checks = load_cfg(root);
    cfg_bad_checks["checks"] = serde_json::json!("npm run lint");
    write_config(root, &cfg_bad_checks);
    runner.expect(
        "checks-not-an-object",
        errors(&repo_check(root)),
        "checks.agents is missing",
        true,
    );
    fixture(root);
}

/// Python `re.sub(r"(?ms)^## Hard rules.*?(?=^## )", replacement, text)`.
pub(super) fn replace_hard_rules_section(text: &str, replacement: &str) -> String {
    let Some(start) = find_hard_rules_line(text) else {
        return text.to_string();
    };
    let mut offset = start;
    let mut end = text.len();
    for line in crate::check::text::python_splitlines(&text[start..]) {
        if offset > start && line.starts_with("## ") {
            end = offset;
            break;
        }
        offset += line.len() + 1;
    }
    let mut out = String::new();
    out.push_str(&text[..start]);
    out.push_str(replacement);
    out.push_str(&text[end..]);
    out
}

fn find_hard_rules_line(text: &str) -> Option<usize> {
    let mut offset = 0;
    for line in crate::check::text::python_splitlines(text) {
        if line.starts_with("## Hard rules") {
            return Some(offset);
        }
        offset += line.len() + 1;
    }
    None
}
