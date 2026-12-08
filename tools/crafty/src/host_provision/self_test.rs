//! `crafty host-provision --self-test` — the offline port of `host_provision.py::self_test`.
//!
//! The Python self-test monkeypatches `api`, `validate_admin`, `verify_host` and `run_tool`; this
//! port substitutes a fake [`GiteaApi`](super::verify::GiteaApi) and a fake [`HostOps`], so the same
//! assertions run in process. The final line is identical
//! (`host_provision self-test: PASS (42 assertions)`), which the differential harness compares byte
//! for byte; the project-tool import assertions are gone with `tools/gitea_provision.py` (the label
//! table and context mapper are compiled in now).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use super::verify::{verify_host, GiteaApi, VerifyReport};
use super::{provision, ApplyRun, HostOps, Mode};
use crate::cli::Env;
use crate::creds::{
    display_path, origin_of, origin_url, read_env_file, read_token_file, resolve_admin_token,
    resolve_api_key, Origin,
};
use crate::provision::labels::manifest;
use crate::provision::Host;

#[derive(Default)]
struct Checker {
    count: usize,
    failures: Vec<String>,
}

impl Checker {
    fn check(&mut self, name: &str, condition: bool, detail: impl std::fmt::Display) {
        self.count += 1;
        if condition {
            return;
        }
        let detail = detail.to_string();
        if detail.is_empty() {
            self.failures.push(name.to_string());
        } else {
            self.failures.push(format!("{name}: {detail}"));
        }
    }
}

// --------------------------------------------------------------------------- fixtures

fn unique_directory(label: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let counter = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let directory = std::env::temp_dir().join(format!(
        "host-provision-{label}-{}-{counter}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&directory).expect("create self-test directory");
    directory
}

fn write_private(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create credential directory");
    }
    std::fs::write(path, content).expect("write credential file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
    }
}

fn write_loose(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create credential directory");
    }
    std::fs::write(path, content).expect("write credential file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).expect("chmod 644");
    }
}

fn fixture_config() -> Value {
    json!({
        "version": 1,
        "slug": "demo",
        "hosting": {
            "kind": "gitea",
            "url": "https://gitea.example.invalid/acme/demo",
            "default_branch": "main"
        },
        "workflow": {
            "enabled": true,
            "provisioned": false,
            "required_checks": ["ci / ci (pull_request)"]
        }
    })
}

fn write_config(path: &Path, config: &Value) {
    let text = serde_json::to_string_pretty(config).expect("serialize config");
    std::fs::write(path, format!("{text}\n")).expect("write config");
}

fn read_config(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect("read config"))
        .expect("parse config")
}

fn set_provisioned(path: &Path, provisioned: bool) {
    let mut config = read_config(path);
    config["workflow"]["provisioned"] = Value::Bool(provisioned);
    write_config(path, &config);
}

// --------------------------------------------------------------------------- fake API for verify

struct FakeApi {
    state: RefCell<FakeState>,
}

struct FakeState {
    labels: Vec<String>,
    protection: bool,
    enable_push: bool,
    enable_force_push: bool,
    required_approvals: Option<Value>,
    variable: String,
}

impl FakeApi {
    fn new() -> Self {
        FakeApi {
            state: RefCell::new(FakeState {
                labels: all_label_names(),
                protection: true,
                enable_push: false,
                enable_force_push: false,
                required_approvals: Some(Value::from(0)),
                variable: "true".to_string(),
            }),
        }
    }
}

fn all_label_names() -> Vec<String> {
    manifest()
        .active(Host::Gitea)
        .map(|label| label.name.clone())
        .collect()
}

impl GiteaApi for FakeApi {
    fn get(&self, path: &str) -> Result<Value, String> {
        let state = self.state.borrow();
        if let Some(page) = path
            .split_once("/labels?limit=50&page=")
            .and_then(|(_, page)| page.parse::<usize>().ok())
        {
            // Gitea caps the page size at 50; mirror that so the self-test covers the paginated
            // verifier read (issue #110) instead of one unbounded page.
            let items = state
                .labels
                .iter()
                .skip((page.saturating_sub(1)) * 50)
                .take(50)
                .map(|name| json!({"name": name}))
                .collect();
            return Ok(Value::Array(items));
        }
        if path.ends_with("/branch_protections") {
            if !state.protection {
                return Ok(Value::Array(Vec::new()));
            }
            let mut rule = json!({
                "branch_name": "main",
                "enable_status_check": true,
                "status_check_contexts": ["ci / ci (pull_request)"],
                "enable_push": state.enable_push,
                "enable_force_push": state.enable_force_push,
            });
            if let Some(approvals) = &state.required_approvals {
                rule["required_approvals"] = approvals.clone();
            }
            return Ok(Value::Array(vec![rule]));
        }
        if path.contains("/actions/variables/CRAFTY_AGENT_APPLY") {
            return Ok(json!({"name": "CRAFTY_AGENT_APPLY", "data": state.variable}));
        }
        Err(format!("unexpected path {path}"))
    }
}

// --------------------------------------------------------------------------- fake host for the flow

#[derive(Default)]
struct FakeHost {
    admin: RefCell<bool>,
    reports: RefCell<VecDeque<VerifyReport>>,
    apply_results: RefCell<VecDeque<ApplyRun>>,
    apply_calls: RefCell<Vec<Option<String>>>,
    factory_tokens: RefCell<Vec<String>>,
}

impl FakeHost {
    fn new(admin: bool) -> Rc<Self> {
        Rc::new(FakeHost {
            admin: RefCell::new(admin),
            ..FakeHost::default()
        })
    }

    fn reset(&self, reports: Vec<VerifyReport>, apply_results: Vec<ApplyRun>) {
        self.reports.borrow_mut().clear();
        self.reports.borrow_mut().extend(reports);
        self.apply_results.borrow_mut().clear();
        self.apply_results.borrow_mut().extend(apply_results);
        self.apply_calls.borrow_mut().clear();
        self.factory_tokens.borrow_mut().clear();
    }

    fn apply_call_count(&self) -> usize {
        self.apply_calls.borrow().len()
    }

    fn last_api_key(&self) -> Option<String> {
        self.apply_calls.borrow().last().cloned().flatten()
    }

    fn take_report(&self) -> VerifyReport {
        self.reports.borrow_mut().pop_front().unwrap_or_default()
    }

    fn take_apply(&self) -> ApplyRun {
        self.apply_results
            .borrow_mut()
            .pop_front()
            .unwrap_or_default()
    }
}

struct SharedHost(Rc<FakeHost>);

impl HostOps for SharedHost {
    fn validate_admin(&self) -> Result<bool, String> {
        Ok(*self.0.admin.borrow())
    }

    fn verify(&self, _config: &Value) -> Result<VerifyReport, String> {
        Ok(self.0.take_report())
    }

    fn apply(&self, _config_path: &Path, api_key: Option<&str>) -> Result<ApplyRun, String> {
        self.0
            .apply_calls
            .borrow_mut()
            .push(api_key.map(str::to_string));
        Ok(self.0.take_apply())
    }
}

#[allow(clippy::too_many_arguments)]
fn run_flow(
    config_path: &Path,
    mode: Mode,
    host: &Rc<FakeHost>,
    reports: Vec<VerifyReport>,
    apply_results: Vec<ApplyRun>,
    environ: Env,
    home: &Path,
    admin_token_file: Option<&str>,
) -> (i32, String, String) {
    host.reset(reports, apply_results);
    let factory_host = Rc::clone(host);
    let factory = move |_server: &str, token: &str| -> Result<Box<dyn HostOps>, String> {
        factory_host
            .factory_tokens
            .borrow_mut()
            .push(token.to_string());
        Ok(Box::new(SharedHost(Rc::clone(&factory_host))))
    };
    let mut out = String::new();
    let mut err = String::new();
    let code = match provision(
        config_path,
        mode,
        &environ,
        home,
        admin_token_file,
        None,
        &factory,
        &mut out,
        &mut err,
    ) {
        Ok(code) => code,
        Err(message) => {
            err.push_str(&format!("host_provision: {message}\n"));
            1
        }
    };
    (code, out, err)
}

fn drift(findings: &[&str]) -> VerifyReport {
    VerifyReport {
        findings: findings
            .iter()
            .map(|finding| (*finding).to_string())
            .collect(),
        unverified: Vec::new(),
        owner_actions: Vec::new(),
    }
}

fn apply_ok() -> ApplyRun {
    ApplyRun {
        exit: 0,
        stdout: "gitea_provision: APPLY acme/demo on https://gitea.example.invalid\n".to_string(),
        stderr: String::new(),
    }
}

fn apply_failed() -> ApplyRun {
    ApplyRun {
        exit: 1,
        stdout: String::new(),
        stderr: String::new(),
    }
}

// --------------------------------------------------------------------------- the assertions

pub(crate) fn run() -> i32 {
    let mut checker = Checker::default();
    let home = unique_directory("home");
    let root = unique_directory("root");
    let work = unique_directory("work");
    let empty_home = unique_directory("empty-home");
    let second_home = unique_directory("home2");
    let config = fixture_config();
    let config_path = root.join(".crafty.json");
    write_config(&config_path, &config);
    // The Python fixture writes a tools/gitea_provision.py stub; the Rust helper needs no tool.

    // -- URL and config helpers -------------------------------------------------
    checker.check(
        "origin normalises the default port",
        origin_of("https://Gitea.Example.Invalid:443/acme/demo")
            == Ok(Origin {
                scheme: "https".to_string(),
                host: "gitea.example.invalid".to_string(),
                port: 443,
            }),
        "",
    );
    checker.check(
        "origin_url drops the default port",
        origin_url("https://gitea.example.invalid/acme/demo")
            .is_ok_and(|url| url == "https://gitea.example.invalid"),
        "",
    );
    checker.check(
        "repo_slug reads owner and repo",
        super::repo_slug(&config).is_ok_and(|(owner, repo)| owner == "acme" && repo == "demo"),
        "",
    );
    checker.check(
        "config errors are blocking",
        super::load_config(&root.join("missing.json")).is_err(),
        "",
    );

    // -- credential file hygiene ------------------------------------------------
    let private = work.join("owner.env");
    write_private(
        &private,
        "GITEA_SERVER=https://gitea.example.invalid\nGITEA_TOKEN=BODY\n",
    );
    checker.check(
        "env file parses KEY=VALUE",
        read_env_file(&private)
            .ok()
            .and_then(|values| values.get("GITEA_TOKEN").cloned())
            .as_deref()
            == Some("BODY"),
        "",
    );
    let loose = work.join("loose.env");
    write_loose(&loose, "GITEA_TOKEN=BODY\n");
    checker.check(
        "a group/world-readable file is refused",
        read_env_file(&loose).is_err(),
        "",
    );
    let bare = work.join("token");
    write_private(&bare, "ADMIN\n");
    checker.check(
        "a bare token file is accepted",
        read_token_file(&bare).ok().as_deref() == Some("ADMIN"),
        "",
    );

    // -- credential resolution order -------------------------------------------
    let gitea_dir = home.join(".config").join("gitea");
    let matched = gitea_dir.join("instance.env");
    write_private(
        &matched,
        "GITEA_SERVER=https://gitea.example.invalid\nGITEA_TOKEN=DISCOVERED\n",
    );
    write_private(
        &gitea_dir.join("other.env"),
        "GITEA_SERVER=https://other.example.invalid\nGITEA_TOKEN=WRONG\n",
    );
    let resolved = resolve_admin_token(&config, &Env::new(), &home, None).expect("resolve");
    checker.check(
        "discovery matches the hosting origin",
        resolved.value.as_deref() == Some("DISCOVERED"),
        resolved.value.clone().unwrap_or_default(),
    );
    checker.check(
        "discovery reports its source",
        Some(format!(
            "owner credential file {}",
            display_path(&matched, &home)
        ))
        .as_deref()
            == resolved.source.as_deref(),
        resolved.source.clone().unwrap_or_default(),
    );
    checker.check(
        "no credential reports no errors",
        resolved.errors.is_empty(),
        format!("{:?}", resolved.errors),
    );
    let mut with_env = Env::new();
    with_env.insert("GITEA_ADMIN_TOKEN".to_string(), "ENV".to_string());
    let resolved = resolve_admin_token(&config, &with_env, &home, None).expect("resolve");
    checker.check(
        "the environment wins over discovery",
        resolved.value.as_deref() == Some("ENV"),
        resolved.value.clone().unwrap_or_default(),
    );
    let dedicated = home
        .join(".config")
        .join("crafty")
        .join("gitea-admin-token");
    write_private(&dedicated, "DEDICATED\n");
    let resolved = resolve_admin_token(&config, &Env::new(), &home, None).expect("resolve");
    checker.check(
        "the dedicated owner file wins over discovery",
        resolved.value.as_deref() == Some("DEDICATED"),
        resolved.value.clone().unwrap_or_default(),
    );
    let loose_explicit = work.join("loose-explicit");
    write_loose(&loose_explicit, "REJECTED\n");
    let resolved = resolve_admin_token(
        &config,
        &with_env,
        &home,
        Some(&loose_explicit.display().to_string()),
    )
    .expect("resolve");
    checker.check(
        "a rejected explicit file falls back and reports the error",
        resolved.value.as_deref() == Some("ENV")
            && resolved
                .errors
                .iter()
                .any(|message| message.contains("chmod 600")),
        format!("{:?}", resolved.errors),
    );
    let explicit = work.join("explicit");
    write_private(&explicit, "EXPLICIT\n");
    let resolved = resolve_admin_token(
        &config,
        &with_env,
        &home,
        Some(&explicit.display().to_string()),
    )
    .expect("resolve");
    checker.check(
        "an explicit token file wins",
        resolved.value.as_deref() == Some("EXPLICIT"),
        resolved.value.clone().unwrap_or_default(),
    );
    let second_gitea = second_home.join(".config").join("gitea");
    write_private(
        &second_gitea.join("other.env"),
        "GITEA_SERVER=https://other.example.invalid\nGITEA_TOKEN=WRONG\n",
    );
    let loose_in_second = second_gitea.join("loose.env");
    write_loose(&loose_in_second, "GITEA_TOKEN=BODY\n");
    let elsewhere = json!({"hosting": {"url": "https://nowhere.example.invalid/acme/demo"}});
    let resolved =
        resolve_admin_token(&elsewhere, &Env::new(), &second_home, None).expect("resolve");
    checker.check(
        "an unmatched origin finds no credential",
        resolved.value.is_none(),
        resolved.value.clone().unwrap_or_default(),
    );
    checker.check(
        "a loose credential file is reported, not used",
        resolved
            .errors
            .iter()
            .any(|message| message.contains("chmod 600")),
        format!("{:?}", resolved.errors),
    );
    let mut with_api_key = Env::new();
    with_api_key.insert("CRAFTY_AGENT_API_KEY".to_string(), "KEY".to_string());
    let api_key = resolve_api_key(&with_api_key, &home, None);
    checker.check(
        "the provider key comes from the environment",
        api_key.value.as_deref() == Some("KEY"),
        "",
    );
    checker.check(
        "the provider key reports its source",
        api_key.source.as_deref() == Some("environment CRAFTY_AGENT_API_KEY"),
        api_key.source.clone().unwrap_or_default(),
    );

    // -- host verification ------------------------------------------------------
    let api = FakeApi::new();
    let report = verify_host(&config, &api).expect("verify");
    checker.check(
        "a provisioned host has no findings",
        report.findings.is_empty(),
        format!("{:?}", report.findings),
    );
    checker.check(
        "a provisioned host has no blind spots",
        report.unverified.is_empty(),
        format!("{:?}", report.unverified),
    );
    {
        let mut state = api.state.borrow_mut();
        state.labels.retain(|name| name != "stage:backlog");
        state.protection = false;
        state.enable_push = true;
        state.variable = "false".to_string();
    }
    let report = verify_host(&config, &api).expect("verify");
    let joined = report.findings.join("\n");
    for expected in [
        "label stage:backlog is missing",
        "branch protection for main is missing",
        "CRAFTY_AGENT_APPLY is not true",
    ] {
        checker.check(
            &format!("drift detects: {expected}"),
            joined.contains(expected),
            joined.clone(),
        );
    }
    {
        let mut state = api.state.borrow_mut();
        state.labels = all_label_names();
        state.protection = true;
        state.enable_push = false;
        state.required_approvals = Some(Value::from(1));
        state.variable = "true".to_string();
    }
    let report = verify_host(&config, &api).expect("verify");
    checker.check(
        "a protection requiring an approval is drift",
        report
            .findings
            .iter()
            .any(|finding| finding.contains("0 approvals")),
        format!("{:?}", report.findings),
    );
    api.state.borrow_mut().required_approvals = None;
    let report = verify_host(&config, &api).expect("verify");
    checker.check(
        "a missing required_approvals is drift",
        report
            .findings
            .iter()
            .any(|finding| finding.contains("0 approvals")),
        format!("{:?}", report.findings),
    );
    api.state.borrow_mut().required_approvals = Some(Value::from(0));

    // -- the provisioning flow --------------------------------------------------
    let host = FakeHost::new(true);
    set_provisioned(&config_path, false);
    let (code, output, errors) = run_flow(
        &config_path,
        Mode::Auto,
        &host,
        Vec::new(),
        Vec::new(),
        Env::new(),
        &home,
        Some(&explicit.display().to_string()),
    );
    checker.check(
        "clean host + provisioned=false records the flag without a write",
        code == 0
            && host.apply_call_count() == 0
            && read_config(&config_path)["workflow"]["provisioned"] == Value::Bool(true),
        format!("{output}{errors}"),
    );
    checker.check(
        "the recorded flag keeps the rest of the config",
        read_config(&config_path)["slug"] == "demo",
        "",
    );
    checker.check(
        "the report does not print the token",
        !format!("{output}{errors}").contains("EXPLICIT"),
        format!("{output}{errors}"),
    );
    set_provisioned(&config_path, true);
    let (code, output, errors) = run_flow(
        &config_path,
        Mode::Auto,
        &host,
        Vec::new(),
        Vec::new(),
        Env::new(),
        &home,
        Some(&explicit.display().to_string()),
    );
    checker.check(
        "clean host + provisioned=true makes no write",
        code == 0 && host.apply_call_count() == 0 && output.contains("no drift"),
        format!("{output}{errors}"),
    );
    set_provisioned(&config_path, true);
    let (code, output, errors) = run_flow(
        &config_path,
        Mode::Auto,
        &host,
        vec![drift(&["label stage:backlog is missing"])],
        vec![apply_ok()],
        Env::new(),
        &home,
        Some(&explicit.display().to_string()),
    );
    checker.check(
        "drift heals with one apply and re-verification",
        code == 0 && host.apply_call_count() == 1,
        format!("{output}{errors}"),
    );
    checker.check(
        "drift healing keeps provisioned true",
        read_config(&config_path)["workflow"]["provisioned"] == Value::Bool(true),
        "",
    );
    set_provisioned(&config_path, false);
    let (code, output, errors) = run_flow(
        &config_path,
        Mode::Auto,
        &host,
        vec![drift(&["branch protection for main is missing"])],
        vec![apply_ok()],
        Env::new(),
        &home,
        Some(&explicit.display().to_string()),
    );
    checker.check(
        "a first run applies and records the flag",
        code == 0
            && host.apply_call_count() == 1
            && read_config(&config_path)["workflow"]["provisioned"] == Value::Bool(true),
        format!("{output}{errors}"),
    );
    checker.check(
        "the admin token reaches the host only through the credential path",
        host.factory_tokens.borrow().as_slice() == ["EXPLICIT"]
            && !format!("{output}{errors}").contains("EXPLICIT"),
        format!("{:?}", host.factory_tokens.borrow()),
    );
    let (code, output, errors) = run_flow(
        &config_path,
        Mode::Auto,
        &host,
        vec![drift(&["label stage:backlog is missing"])],
        vec![apply_ok()],
        with_api_key.clone(),
        &home,
        Some(&explicit.display().to_string()),
    );
    checker.check(
        "the provider key is passed through the environment",
        code == 0 && host.last_api_key().as_deref() == Some("KEY"),
        format!("{output}{errors} last_api_key={:?}", host.last_api_key()),
    );
    set_provisioned(&config_path, false);
    let (code, output, errors) = run_flow(
        &config_path,
        Mode::Auto,
        &host,
        vec![drift(&["label stage:backlog is missing"])],
        vec![apply_failed()],
        Env::new(),
        &home,
        Some(&explicit.display().to_string()),
    );
    checker.check(
        "a failed apply returns 1 and leaves provisioned false",
        code == 1 && read_config(&config_path)["workflow"]["provisioned"] == Value::Bool(false),
        format!("{output}{errors}"),
    );
    set_provisioned(&config_path, false);
    let (code, output, errors) = run_flow(
        &config_path,
        Mode::Auto,
        &host,
        vec![
            drift(&["label stage:backlog is missing"]),
            drift(&["label stage:planned is missing"]),
        ],
        vec![apply_ok()],
        Env::new(),
        &home,
        Some(&explicit.display().to_string()),
    );
    checker.check(
        "persisting drift after apply returns 1 and leaves provisioned false",
        code == 1 && read_config(&config_path)["workflow"]["provisioned"] == Value::Bool(false),
        format!("{output}{errors}"),
    );
    set_provisioned(&config_path, false);
    let factory_host = Rc::clone(&host);
    host.reset(Vec::new(), Vec::new());
    let factory = move |_server: &str, token: &str| -> Result<Box<dyn HostOps>, String> {
        factory_host
            .factory_tokens
            .borrow_mut()
            .push(token.to_string());
        Ok(Box::new(SharedHost(Rc::clone(&factory_host))))
    };
    let mut output = String::new();
    let mut errors = String::new();
    let code = provision(
        &config_path,
        Mode::Auto,
        &Env::new(),
        &empty_home,
        None,
        None,
        &factory,
        &mut output,
        &mut errors,
    )
    .unwrap_or(1);
    checker.check(
        "a missing credential is owner-side and writes nothing",
        code == 2
            && host.apply_call_count() == 0
            && format!("{output}{errors}").contains("no write was made"),
        format!("{output}{errors}"),
    );
    *host.admin.borrow_mut() = false;
    let (code, _output, errors) = run_flow(
        &config_path,
        Mode::Auto,
        &host,
        Vec::new(),
        Vec::new(),
        Env::new(),
        &empty_home,
        Some(&explicit.display().to_string()),
    );
    checker.check(
        "a non-admin credential is refused",
        code == 2 && errors.contains("not an instance admin"),
        errors.clone(),
    );
    *host.admin.borrow_mut() = true;
    let non_gitea = work.join("non-gitea.json");
    let mut other = fixture_config();
    other["hosting"]["kind"] = Value::from("github");
    write_config(&non_gitea, &other);
    let (code, output, errors) = run_flow(
        &non_gitea,
        Mode::Auto,
        &host,
        Vec::new(),
        Vec::new(),
        Env::new(),
        &home,
        Some(&explicit.display().to_string()),
    );
    checker.check(
        "a non-Gitea host is skipped",
        code == 0 && output.contains("nothing to provision"),
        format!("{output}{errors}"),
    );
    let disabled = work.join("disabled.json");
    let mut disabled_config = fixture_config();
    disabled_config["workflow"]["enabled"] = Value::from(false);
    write_config(&disabled, &disabled_config);
    let (code, _output, errors) = run_flow(
        &disabled,
        Mode::Auto,
        &host,
        Vec::new(),
        Vec::new(),
        Env::new(),
        &home,
        Some(&explicit.display().to_string()),
    );
    checker.check(
        "a disabled workflow is owner-side",
        code == 2,
        errors.clone(),
    );
    set_provisioned(&config_path, true);
    let (code, output, errors) = run_flow(
        &config_path,
        Mode::Check,
        &host,
        Vec::new(),
        Vec::new(),
        Env::new(),
        &home,
        Some(&explicit.display().to_string()),
    );
    checker.check(
        "--check on a clean host makes no write",
        code == 0 && host.apply_call_count() == 0 && output.contains("no drift"),
        format!("{output}{errors}"),
    );
    let (code, _output, _errors) = run_flow(
        &config_path,
        Mode::Check,
        &host,
        vec![drift(&["label stage:backlog is missing"])],
        Vec::new(),
        Env::new(),
        &home,
        Some(&explicit.display().to_string()),
    );
    checker.check(
        "--check on a drifted host returns 1 and makes no write",
        code == 1 && host.apply_call_count() == 0,
        "",
    );

    for directory in [&home, &root, &work, &empty_home, &second_home] {
        std::fs::remove_dir_all(directory).ok();
    }
    if checker.failures.is_empty() {
        println!(
            "host_provision self-test: PASS ({} assertions)",
            checker.count
        );
        0
    } else {
        for failure in &checker.failures {
            eprintln!("FAIL {failure}");
        }
        println!(
            "host_provision self-test: FAIL ({} of {} assertions)",
            checker.failures.len(),
            checker.count
        );
        1
    }
}

#[cfg(test)]
mod tests {
    use super::run;

    #[test]
    fn the_host_provision_self_test_passes() {
        // The offline self-test fakes the host API; `cargo test` runs it here so a verifier request
        // path change cannot silently desynchronise the fake (issue #110 review finding).
        assert_eq!(run(), 0, "host_provision --self-test must stay green");
    }
}
