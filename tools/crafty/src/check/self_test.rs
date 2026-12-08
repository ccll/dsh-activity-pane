//! `--self-test`: the checker fixture and its 137 assertions, in Rust.
//!
//! `crafty_check.py::self_test` builds one scratch repository, then mutates it to prove every
//! check catches the failure it claims (and that a clean fixture passes). This module transcribes
//! the fixture and the assertions one for one, so `--self-test` prints the same PASS line and the
//! same failure list as Python, and `cargo test` runs the proof without the Python tool.
//!
//! Assertion order, fixture bytes and the number/targets of `expect` calls follow the Python
//! function (137 assertions: one clean fixture + 136 failure checks). The helpers the fixture
//! exercises (`pr_check`, `state_write`/`state_check`, `ledger_check`, baseline replay) also back
//! the C3b CLI modes.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::check::config::{self, ConfigLoad};
use crate::check::json::{self, Json};
use crate::check::text::read_text;
use crate::check::{pr, rules, Problem, Report};

/// The `--self-test` outcome for the CLI.
pub(crate) fn self_test_outcome() -> crate::check::Outcome {
    let result = run_self_test();
    if result.failures.is_empty() {
        crate::check::Outcome {
            exit: crate::EXIT_OK,
            stdout: format!(
                "crafty_check self-test: PASS (1 clean fixture, {} failure checks)\n",
                result.checks
            ),
            stderr: String::new(),
        }
    } else {
        let mut stdout = String::from("crafty_check self-test: FAIL\n");
        for failure in &result.failures {
            stdout.push_str("  - ");
            stdout.push_str(failure);
            stdout.push('\n');
        }
        crate::check::Outcome {
            exit: crate::EXIT_FAIL,
            stdout,
            stderr: String::new(),
        }
    }
}

pub(crate) struct SelfTestResult {
    pub checks: usize,
    pub failures: Vec<String>,
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        use std::sync::atomic::AtomicUsize as Atomic;
        static COUNTER: Atomic = Atomic::new(0);
        let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path =
            std::env::temp_dir().join(format!("{prefix}{}-{counter}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create self-test directory");
        TempDir { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn write(root: &Path, relative: &str, text: &str) {
    let full = root.join(relative);
    if let Some(parent) = full.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).expect("create fixture parent");
        }
    }
    std::fs::write(full, text).expect("write fixture file");
}

fn read(path: &Path) -> Option<String> {
    read_text(path)
}

/// Python `load_config(root)` (the fixture always has a valid config when this is called).
fn load_cfg(root: &Path) -> Value {
    match config::load_config(root) {
        ConfigLoad::Value(value) => value,
        other => panic!("fixture config missing: {other:?}"),
    }
}

fn write_config(root: &Path, cfg: &Value) {
    write(
        root,
        ".crafty.json",
        &json::pretty_dumps(&Json::from_serde(cfg)),
    );
}

fn repo_check(root: &Path) -> Report {
    rules::repo_check(root, None)
}

fn repo_check_cfg(root: &Path, cfg: &Value) -> Report {
    rules::repo_check_with_load(root, ConfigLoad::Value(cfg.clone()), None)
}

fn repo_check_cfg_menu(root: &Path, cfg: &Value, menu: &Path) -> Report {
    rules::repo_check_with_load(root, ConfigLoad::Value(cfg.clone()), Some(menu))
}

fn message_contains(problems: &[Problem], needle: &str) -> bool {
    problems
        .iter()
        .any(|problem| problem.message.contains(needle))
}

struct Runner {
    checks: usize,
    failures: Vec<String>,
}

impl Runner {
    fn expect(&mut self, name: &str, problems: &[Problem], needle: &str, should_fail: bool) {
        self.checks += 1;
        let found = message_contains(problems, needle);
        if found != should_fail {
            self.failures.push(format!(
                "{name}: expected {} containing {needle:?}",
                if should_fail {
                    "a problem"
                } else {
                    "no problem"
                }
            ));
        }
    }

    fn expect_condition(&mut self, name: &str, condition: bool) {
        self.checks += 1;
        if !condition {
            self.failures.push(format!("{name}: condition not met"));
        }
    }

    fn fail(&mut self, message: String) {
        self.failures.push(message);
    }
}

fn errors(report: &Report) -> &[Problem] {
    &report.errors
}

fn warnings(report: &Report) -> &[Problem] {
    &report.warnings
}

fn info_strings(report: &Report, key: &str) -> Vec<String> {
    report
        .info
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| match value {
            Json::Array(items) => Some(
                items
                    .iter()
                    .filter_map(|item| match item {
                        Json::String(text) => Some(text.clone()),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => None,
        })
        .unwrap_or_default()
}

fn info_json<'a>(report: &'a Report, key: &str) -> Option<&'a Json> {
    report
        .info
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

/// Python `_fixture(root)`.
fn fixture(root: &Path) {
    write(
        root,
        "AGENTS.md",
        concat!(
            "# Demo: instructions for agents\n\n",
            "<!-- crafty:begin — refreshed by /crafty -->\n",
            "## Start here\n- Commands: `npm run lint` before every commit.\n\n",
            "## Hard rules (what enforces each)\n",
            "1. Never skip a test to go green. — check: `npm run lint`\n\n",
            "## Skills: read the one for your task\n\n",
            "| Skill | When |\n|---|---|\n",
            "| `.agents/skills/demo-architecture/SKILL.md` | where code goes |\n\n",
            "## Documents\n- `docs/spec/README.md` — normative.\n",
            "- `docs/reference/README.md` — explanations.\n",
            "<!-- crafty:end -->\n\n## Notes\n\nProject additions go here.\n"
        ),
    );
    write(
        root,
        ".agents/skills/README.md",
        "| Skill | When |\n|---|---|\n| [`demo-architecture`](demo-architecture/SKILL.md) | where code goes |\n",
    );
    write(
        root,
        ".agents/skills/demo-architecture/SKILL.md",
        concat!(
            "---\nname: demo-architecture\ndescription: \"Use when deciding where code belongs.\"\n---\n",
            "# Architecture\n\n## Read first\n\n- `docs/spec/architecture.md`\n\n## Do\n\n1. Put code in `src/`.\n"
        ),
    );
    write(
        root,
        "package.json",
        &json::pretty_dumps(&Json::Object(vec![(
            "scripts".to_string(),
            Json::Object(vec![
                ("lint".to_string(), Json::string("eslint .")),
                ("test".to_string(), Json::string("vitest")),
            ]),
        )])),
    );
    write(
        root,
        "docs/README.md",
        "# Docs\n\n- `docs/spec/README.md`\n- `docs/reference/README.md`\n",
    );
    write(
        root,
        "docs/spec/README.md",
        concat!(
            "# Spec\n\n| File | Answers |\n|---|---|\n| `product.md` | what |\n",
            "| `architecture.md` | where |\n\n## 权威顺序\n\n",
            "1. `decisions/` 中 `Status: accepted` 的决策记录\n",
            "2. `product.md` 的范围与不做\n",
            "3. `areas/*.md` 的领域契约\n",
            "4. `architecture.md` 的架构与依赖方向\n",
            "5. `principles.md` 的其余规范条目\n",
            "6. `docs/reference/` 永不优先；与本目录冲突时它已经过期\n"
        ),
    );
    write(
        root,
        "docs/spec/product.md",
        "# Product\n\n> Enforced by: judgment\n\nDo the thing.\n",
    );
    write(
        root,
        "docs/spec/architecture.md",
        "# Architecture\n\n> Enforced by: `npm run lint`\n\nLayers.\n",
    );
    write(
        root,
        "docs/reference/README.md",
        concat!(
            "# Derived\n\n| File | One line |\n|---|---|\n",
            "| `why/0001-stack.md` | why |\n",
            "| `audits/2026-01-01-demo-audit.md` | audit |\n",
            "| `changes/2026-01-01-demo-change.md` | change |\n",
            "| `receipts/2026-01-01-demo-check.md` | receipt |\n"
        ),
    );
    write(
        root,
        "docs/reference/why/0001-stack.md",
        "---\nstatus: current\naudience: contributors\nverified: abc1234 2026-01-01\n---\n# Why\n\nBecause.\n",
    );
    write(
        root,
        "docs/reference/audits/2026-01-01-demo-audit.md",
        concat!(
            "---\nstatus: current\naudience: contributors\nverified: abc1234 2026-01-01\n",
            "date: 2026-01-01\n---\n# Demo audit\n\nAs of 2026-01-01.\n\nNo findings.\n"
        ),
    );
    write(
        root,
        "docs/reference/changes/2026-01-01-demo-change.md",
        concat!(
            "---\nscope: service\nstatus: done\ndate: 2026-01-01\n---\n# Demo change\n\n",
            "## 验证\n\n- 命令: `npm run lint`\n"
        ),
    );
    write(
        root,
        "docs/reference/receipts/2026-01-01-demo-check.md",
        concat!(
            "---\ndate: 2026-01-01\nstatus: frozen\nkind: smoke\n---\n# Demo check\n\n",
            "证据: `npm run lint` → 0 errors\n"
        ),
    );
    // The delivered toolkit is one crate; the fixture carries placeholders for every baseline file
    // the stale-whitelist check would otherwise report. `tools/crafty_check.py` stays only as a
    // citation target for the root-relative citation probe below (it is no longer baseline).
    for relative in [
        "tools/crafty/Cargo.toml",
        "tools/crafty/Cargo.lock",
        "tools/crafty/crafty",
        "tools/crafty/src/main.rs",
        "tools/agent_headings.json",
    ] {
        write(root, relative, "# fixture placeholder\n");
    }
    write(
        root,
        "tools/crafty_check.py",
        "# placeholder; replaced by the real checker\n",
    );
    write(
        root,
        ".crafty.json",
        &json::pretty_dumps(&Json::from_serde(&serde_json::json!({
            "version": 1,
            "slug": "demo",
            "domain": "web-app",
            "hierarchy": {"model": "strict"},
            "hosting": {"kind": "github"},
            "records": {"changes": "docs/reference/changes", "receipts": "docs/reference/receipts"},
            "checks": {"agents": "cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check", "fast": "npm run lint"},
            "caps": {"agents": 8000, "skill": 5000, "skill_max": 16000, "task_load": 12000, "catalog": 2500},
            "load_sets": [{"task": "place a change", "skills": ["demo-architecture"], "specs": ["docs/spec/architecture.md"]}]
        }))),
    );
    write(
        root,
        ".github/workflows/ci.yml",
        "jobs:\n  agents:\n    steps:\n      - run: cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check\n",
    );
    std::fs::create_dir_all(root.join("src")).expect("create src");
}

/// Python `self_test()`: run the fixture and every negative probe.
pub(crate) fn run_self_test() -> SelfTestResult {
    let mut runner = Runner {
        checks: 0,
        failures: Vec::new(),
    };
    let root_dir = TempDir::new("crafty-selftest-");
    let root = root_dir.path.as_path();
    fixture(root);
    let report = repo_check(root);
    if !report.ok() {
        runner.fail(format!(
            "clean fixture should pass, got: {}",
            report
                .errors
                .iter()
                .map(|problem| problem.message.clone())
                .collect::<Vec<String>>()
                .join("; ")
        ));
    }

    // 0a. hierarchy model: the key is declared, invalid values fail, and under strict a roadmap
    // milestone column that cites an issue number is a warning (loose keeps the old behaviour).
    let mut cfg_no_hierarchy = load_cfg(root);
    cfg_no_hierarchy
        .as_object_mut()
        .expect("fixture config is an object")
        .remove("hierarchy");
    runner.expect(
        "hierarchy-model-missing",
        warnings(&repo_check_cfg(root, &cfg_no_hierarchy)),
        "hierarchy.model is missing",
        true,
    );
    let mut cfg_bad_hierarchy = load_cfg(root);
    cfg_bad_hierarchy["hierarchy"] = serde_json::json!({"model": "milestone"});
    runner.expect(
        "hierarchy-model-invalid",
        errors(&repo_check_cfg(root, &cfg_bad_hierarchy)),
        "hierarchy.model",
        true,
    );
    let mut cfg_hierarchy_shape = load_cfg(root);
    cfg_hierarchy_shape["hierarchy"] = serde_json::json!("strict");
    runner.expect(
        "hierarchy-model-not-object",
        errors(&repo_check_cfg(root, &cfg_hierarchy_shape)),
        "hierarchy.model",
        true,
    );
    write(
        root,
        "ROADMAP.md",
        "# Demo ROADMAP\n\n| 方向 | milestone | 进度 |\n| --- | --- | --- |\n| 闭环 | issue #60 | 3/8 |\n",
    );
    let mut cfg_strict = load_cfg(root);
    cfg_strict["hierarchy"] = serde_json::json!({"model": "strict"});
    runner.expect(
        "hierarchy-roadmap-milestone-column",
        warnings(&repo_check_cfg(root, &cfg_strict)),
        "milestone column cites issue",
        true,
    );
    let mut cfg_loose = load_cfg(root);
    cfg_loose["hierarchy"] = serde_json::json!({"model": "loose"});
    runner.expect(
        "hierarchy-roadmap-milestone-column-loose",
        warnings(&repo_check_cfg(root, &cfg_loose)),
        "milestone column cites issue",
        false,
    );
    std::fs::remove_file(root.join("ROADMAP.md")).expect("remove fixture ROADMAP");

    // 0. full-install contract: a template-backed skill or baseline file may not be missing.
    let mut cfg_full = load_cfg(root);
    cfg_full["framework_skills"] = serde_json::json!(["demo-architecture"]);
    cfg_full["hosting"]["kind"] = serde_json::json!("gitea");
    cfg_full["workflow"] = serde_json::json!({"enabled": true});
    runner.expect(
        "template-skill-missing",
        errors(&repo_check_cfg(root, &cfg_full)),
        "missing template-backed skill",
        true,
    );
    runner.expect(
        "delivery-baseline-missing",
        errors(&repo_check_cfg(root, &cfg_full)),
        "delivery baseline file is missing",
        true,
    );
    let mut cfg_github = load_cfg(root);
    cfg_github["framework_skills"] = serde_json::json!(["demo-architecture"]);
    cfg_github["hosting"]["kind"] = serde_json::json!("github");
    cfg_github["workflow"] = serde_json::json!({"enabled": true});
    write(
        root,
        ".github/workflows/ci.yml",
        "jobs:\n  e2e:\n    steps:\n      - run: echo demo\n",
    );
    runner.expect(
        "empty-e2e-lane",
        errors(&repo_check_cfg(root, &cfg_github)),
        "checks.e2e is empty",
        true,
    );
    let mut cfg_noreg = load_cfg(root);
    cfg_noreg["hosting"]["kind"] = serde_json::json!("gitea");
    cfg_noreg["workflow"] = serde_json::json!({"enabled": true});
    runner.expect(
        "registry-missing",
        errors(&repo_check_cfg(root, &cfg_noreg)),
        "`framework_skills` is missing/empty",
        true,
    );
    let skill_text =
        read(&root.join(".agents/skills/demo-architecture/SKILL.md")).unwrap_or_default();
    write(
        root,
        ".agents/skills/demo-architecture/SKILL.md",
        &format!("{skill_text}\n\nOWNER ACTION: configure checks.audit\n"),
    );
    runner.expect(
        "owner-action",
        warnings(&repo_check(root)),
        "OWNER ACTION",
        true,
    );
    fixture(root);
    write(
        root,
        ".github/workflows/ci.yml",
        "jobs:\n  agents:\n    steps:\n      - run: echo \"OWNER ACTION: configure checks.e2e\"\n",
    );
    let echo_report = repo_check(root);
    runner.expect_condition(
        "owner-action-echo",
        warnings(&echo_report).iter().any(|warning| {
            warning.path == ".github/workflows/ci.yml" && warning.message.contains("OWNER ACTION")
        }),
    );
    fixture(root);

    // 1. a skill missing from the router.
    write(
        root,
        ".agents/skills/demo-testing/SKILL.md",
        "---\nname: demo-testing\ndescription: \"Use when writing tests.\"\n---\n# Testing\n",
    );
    runner.expect(
        "router-missing-row",
        errors(&repo_check(root)),
        "does not list .agents/skills/demo-testing",
        true,
    );
    let _ = std::fs::remove_dir_all(root.join(".agents/skills/demo-testing"));

    // 2. a cited path that does not exist.
    let agents = read(&root.join("AGENTS.md")).unwrap_or_default();
    write(
        root,
        "AGENTS.md",
        &format!("{agents}\nSee `docs/spec/missing.md`.\n"),
    );
    runner.expect(
        "dead-citation",
        errors(&repo_check(root)),
        "`docs/spec/missing.md` does not exist",
        true,
    );
    fixture(root);

    // 3. a fabricated package script.
    let skill_text =
        read(&root.join(".agents/skills/demo-architecture/SKILL.md")).unwrap_or_default();
    write(
        root,
        ".agents/skills/demo-architecture/SKILL.md",
        &format!("{skill_text}\nRun `npm run nope`.\n"),
    );
    runner.expect(
        "fake-script",
        errors(&repo_check(root)),
        "no script 'nope'",
        true,
    );
    fixture(root);

    // 4. a spec file missing from its index.
    write(
        root,
        "docs/spec/quality.md",
        "# Quality\n\n> Enforced by: judgment\n",
    );
    runner.expect(
        "index-missing",
        errors(&repo_check(root)),
        "docs/spec/quality.md is not listed",
        true,
    );
    let _ = std::fs::remove_file(root.join("docs/spec/quality.md"));

    // 5. an oversized skill.
    let big = format!(
        "---\nname: demo-architecture\ndescription: \"Use when x.\"\n---\n{}",
        "x".repeat(17000)
    );
    write(root, ".agents/skills/demo-architecture/SKILL.md", &big);
    runner.expect(
        "skill-safety-valve",
        errors(&repo_check(root)),
        "safety valve",
        true,
    );
    fixture(root);

    // 6. a hard rule without an enforcer tag (warning).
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
        "rule-tag",
        warnings(&repo_check(root)),
        "no strength tag",
        true,
    );
    fixture(root);

    // 7. PR declarations.
    let good = "Fixes #12\n\nSpec change: no\n\nEvidence: `npm run lint` passed, 0 errors.\n";
    if !pr::pr_check(good, None, None, root).ok() {
        runner.fail(format!(
            "a well-formed PR body should pass: {}",
            pr::pr_check(good, None, None, root)
                .errors
                .iter()
                .map(|problem| problem.message.clone())
                .collect::<Vec<String>>()
                .join("; ")
        ));
    }
    runner.expect(
        "pr-missing-spec",
        errors(&pr::pr_check(
            "Fixes #12\n\nEvidence: ran the tests\n",
            None,
            None,
            root,
        )),
        "Spec change",
        true,
    );
    runner.expect(
        "pr-missing-evidence",
        errors(&pr::pr_check(
            "Fixes #12\n\nSpec change: no\n",
            None,
            None,
            root,
        )),
        "Evidence",
        true,
    );
    runner.expect(
        "pr-missing-ref",
        errors(&pr::pr_check(
            "Spec change: no\n\nEvidence: ran it\n",
            None,
            None,
            root,
        )),
        "Fixes",
        true,
    );
    runner.expect(
        "pr-bad-spec",
        errors(&pr::pr_check(
            "Fixes #1\n\nSpec change: maybe\n\nEvidence: x\n",
            None,
            None,
            root,
        )),
        "not `no` or `yes",
        true,
    );
    runner.expect(
        "pr-cites-missing-spec",
        errors(&pr::pr_check(
            "Fixes #1\n\nSpec change: yes — docs/spec/gone.md\n\nEvidence: x\n",
            None,
            None,
            root,
        )),
        "does not exist",
        true,
    );

    // 8. PR rules from .crafty.json: a required line and a changed-path guard.
    let mut cfg = load_cfg(root);
    cfg["pr_rules"] = serde_json::json!({
        "required": ["Test change:"],
        "guards": [{"changed": ["installer/"], "line": "Packaging change:", "values": ["yes", "no"]}]
    });
    runner.expect(
        "pr-required-line",
        errors(&pr::pr_check(good, Some(&cfg), None, root)),
        "missing `Test change:`",
        true,
    );
    runner.expect(
        "pr-guard-line",
        errors(&pr::pr_check(
            good,
            Some(&cfg),
            Some(&["installer/setup.nsi".to_string()]),
            root,
        )),
        "Packaging change",
        true,
    );
    runner.expect(
        "pr-guard-value",
        errors(&pr::pr_check(
            &format!("{good}\nTest change: none\nPackaging change: maybe\n"),
            Some(&cfg),
            Some(&["installer/setup.nsi".to_string()]),
            root,
        )),
        "allowed values: yes, no",
        true,
    );
    if !pr::pr_check(
        &format!("{good}\nTest change: none\nPackaging change: yes\n"),
        Some(&cfg),
        Some(&["installer/setup.nsi".to_string()]),
        root,
    )
    .errors
    .is_empty()
    {
        runner.fail("PR with required lines present should pass".to_string());
    }

    // 9. a decision record without a Status line.
    write(
        root,
        "docs/spec/decisions/README.md",
        "# Decisions\n\n| [ADR-0001](ADR-0001-stack.md) | stack | accepted | 2026-01-01 |\n",
    );
    write(
        root,
        "docs/spec/decisions/ADR-0001-stack.md",
        "# ADR-0001: stack\n\n## Decision\n\nUse go.\n",
    );
    runner.expect(
        "adr-no-status",
        errors(&repo_check(root)),
        "no `Status:` line",
        true,
    );
    write(
        root,
        "docs/spec/decisions/ADR-0001-stack.md",
        "# ADR-0001: stack\n\n- Status: accepted\n",
    );
    let report = repo_check(root);
    if !report.errors.is_empty() {
        runner.fail(format!(
            "an ADR with a Status line should pass: {}",
            report
                .errors
                .iter()
                .map(|problem| problem.message.clone())
                .collect::<Vec<String>>()
                .join("; ")
        ));
    }
    let _ = std::fs::remove_dir_all(root.join("docs/spec/decisions"));

    // 10. numbered items outside "Hard rules" are not rules.
    let agents = read(&root.join("AGENTS.md")).unwrap_or_default();
    write(
        root,
        "AGENTS.md",
        &format!("{agents}\n## Work loop\n\n1. Claim.\n2. Branch.\n3. Change.\n"),
    );
    if repo_check(root).warnings.iter().any(|warning| {
        warning.message.contains("hard rules")
            || warning.message.contains("hard rule has no strength tag")
    }) {
        runner.fail("numbered items in the work loop were counted as hard rules".to_string());
    }
    fixture(root);

    // 11. a planned path: cited, not yet on disk, declared in .crafty.json.
    let agents = read(&root.join("AGENTS.md")).unwrap_or_default();
    write(
        root,
        "AGENTS.md",
        &format!("{agents}\nSchema lives in `src/server/db/migrations/`.\n"),
    );
    let mut cfg2 = load_cfg(root);
    cfg2["planned_paths"] = serde_json::json!(["src/server/db/"]);
    let report = repo_check_cfg(root, &cfg2);
    if report
        .errors
        .iter()
        .any(|error| error.message.contains("does not exist"))
    {
        runner.fail("a declared planned path should not fail the citation check".to_string());
    }
    let planned = report
        .info
        .iter()
        .find(|(name, _)| name == "planned_citations")
        .and_then(|(_, value)| match value {
            Json::Int(number) => Some(*number),
            _ => None,
        });
    if planned != Some(1) {
        runner.fail(format!(
            "planned citation count should be 1, got {planned:?}"
        ));
    }
    fixture(root);

    // 12. a spec naming an enforcer script that does not exist.
    write(
        root,
        "docs/spec/product.md",
        "# Product\n\n> Enforced by: `npm run doesnotexist`\n",
    );
    runner.expect(
        "spec-enforcer",
        errors(&repo_check(root)),
        "no script 'doesnotexist'",
        true,
    );
    fixture(root);

    self_test_state(&mut runner, root);
    self_test_assets(&mut runner, root);
    self_test_rules(&mut runner, root);
    self_test_traceability(&mut runner, root);
    self_test_secrets_and_sizes(&mut runner, root);
    self_test_load_sets_and_rules(&mut runner, root);
    self_test_pr_defaults(&mut runner, root);
    self_test_quality_and_ledgers(&mut runner, root);
    self_test_baseline_and_ci(&mut runner, root);
    self_test_coverage_probes(&mut runner, root);
    self_test_citations(&mut runner, root);
    self_test_misc(&mut runner, root);
    self_test_coverage_records(&mut runner, root);
    self_test_headings_and_frameworks(&mut runner, root);
    self_test_final(&mut runner, root);
    self_test_label_manifest(&mut runner, root);

    SelfTestResult {
        checks: runner.checks,
        failures: runner.failures,
    }
}

mod sections;

use sections::{
    self_test_assets, self_test_baseline_and_ci, self_test_citations, self_test_coverage_probes,
    self_test_coverage_records, self_test_final, self_test_headings_and_frameworks,
    self_test_label_manifest, self_test_load_sets_and_rules, self_test_misc, self_test_pr_defaults,
    self_test_quality_and_ledgers, self_test_rules, self_test_secrets_and_sizes, self_test_state,
    self_test_traceability,
};
