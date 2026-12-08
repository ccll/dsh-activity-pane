//! `crafty provision labels` — audit, non-destructive apply and owner-driven retirement of the
//! framework label set.
//!
//! The label set is the crate's single manifest ([`crate::provision::labels`],
//! `src/provision/labels_manifest.json`). This subcommand is the only path that normalises colours
//! and descriptions and the only path that touches retired labels:
//!
//! - `crafty provision labels` (default, same as `--audit`): read-only report of missing labels,
//!   colour/description/archived drift, retired labels still on the host and unmanaged labels.
//!   Exit 1 when anything is actionable, 0 when the host matches the manifest.
//! - `--apply`: create missing labels and normalise drift (never renames, archives or deletes).
//! - `--apply --retire`: execute the manifest's `retired` registry for the host. Object-level work
//!   is scoped by `scope` (`open`/`all`):
//!   * `rename` renames the label definition in place (object associations survive);
//!   * `map` adds the replacement to objects that do not already carry another label on the same
//!     axis (so the "exactly one `stage:*`" invariant holds), removes the retired label from the
//!     objects in scope, then archives (or `--hard-delete` deletes) the definition;
//!   * `archive` archives the definition; with `--detach-open` it first removes the label from open
//!     objects;
//!   * `detach` removes the label from the objects in scope, then archives the definition;
//!   * `delete` is only executed with `--hard-delete`; otherwise it is treated as archive.
//!     Without `--apply`, `--retire` prints the same plan without writing.
//! - `--keep NAME,...` exempts retired names the project intentionally keeps.
//!
//! Safety: only names in the manifest (active or retired) are ever written; unmanaged labels are
//! reported and never touched; every write is dry-run by default; credentials are resolved like the
//! rest of the provisioning family (environment or an owner file under `~/.config/`, mode 600) and
//! are never printed or placed on a command line.
//!
//! After a successful `--apply --retire`, the executed retirements are appended to
//! `.crafty.json upgrades.decisions` (`choice: sync`), so a refresh can see what the owner ran. The
//! write is textual (see [`crate::host_provision::json_edit`]) and keeps the owner's formatting.

mod gitea;
mod github;

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::cli::{self, emit, usage_exit, Outcome};
use crate::creds;
use crate::provision::labels::{ManifestLabel, RetireAction, RetireScope, RetiredLabel};
use crate::provision::{labels, truthy, Host};
use crate::tea::TeaSession;
use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};

/// One label as the host currently holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteLabel {
    pub id: String,
    pub name: String,
    pub color: String,
    pub description: String,
    pub archived: bool,
}

/// One issue/PR as a label scan returns it: its number and its current label names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ObjectRef {
    pub number: u64,
    pub labels: Vec<String>,
}

/// The host operations the lifecycle needs. Reads are always performed; the orchestration decides
/// whether a write happens (dry-run never calls one).
pub(crate) trait LabelHost {
    fn list_labels(&self) -> Result<Vec<RemoteLabel>, String>;
    fn create_label(&self, label: &ManifestLabel) -> Result<(), String>;
    fn update_label(&self, remote: &RemoteLabel, label: &ManifestLabel) -> Result<(), String>;
    fn rename_label(&self, remote: &RemoteLabel, label: &ManifestLabel) -> Result<(), String>;
    /// Archive the definition; `Ok(false)` means the host does not support archiving.
    fn archive_label(&self, remote: &RemoteLabel) -> Result<bool, String>;
    fn delete_label(&self, remote: &RemoteLabel) -> Result<(), String>;
    fn objects_with_label(&self, name: &str, scope: RetireScope) -> Result<Vec<ObjectRef>, String>;
    fn add_label(&self, object: &ObjectRef, name: &str) -> Result<(), String>;
    fn remove_label(&self, object: &ObjectRef, remote: &RemoteLabel) -> Result<(), String>;
}

const USAGE: &str = "\
usage: crafty provision labels [--audit|--apply|--retire] [options]

Audit, normalise and retire the framework label set. Dry-run by default: `--apply` is needed for
every write. Only labels named in the crate manifest are touched.

options:
  --audit                read-only report (default)
  --apply                create missing labels and normalise colour/description drift
  --retire               process the manifest's retired registry (plan only without --apply)
  --hard-delete          with --retire: delete retired definitions instead of archiving them
  --detach-open          with --retire --apply: remove archived labels from open objects first
  --keep NAME,...        retired names to keep (may be repeated)
  --host github|gitea    override .crafty.json hosting.kind (must match when both are present)
  --config PATH          .crafty.json path (default .crafty.json)
  --slug OWNER/REPO      override the repository derived from hosting.url
  --server URL           Gitea server (default GITEA_SERVER)
  --token-file PATH      owner credential file with the Gitea admin token (mode 600)
  --dry-run              print the plan only (default; conflicts with --apply)
  -h, --help             this help
";

#[derive(Debug, Clone)]
struct Args {
    host: Option<String>,
    config: PathBuf,
    slug: Option<String>,
    server: Option<String>,
    token_file: Option<String>,
    apply: bool,
    dry_run: bool,
    audit: bool,
    retire: bool,
    hard_delete: bool,
    detach_open: bool,
    keep: Vec<String>,
    help: bool,
}

fn parse(arguments: &[String]) -> Result<Args, String> {
    let mut args = Args {
        host: None,
        config: PathBuf::from(".crafty.json"),
        slug: None,
        server: None,
        token_file: None,
        apply: false,
        dry_run: false,
        audit: false,
        retire: false,
        hard_delete: false,
        detach_open: false,
        keep: Vec::new(),
        help: false,
    };
    let mut iter = arguments.iter();
    while let Some(argument) = iter.next() {
        let argument = argument.as_str();
        match argument {
            "-h" | "--help" => args.help = true,
            "--apply" => args.apply = true,
            "--dry-run" => args.dry_run = true,
            "--audit" => args.audit = true,
            "--retire" => args.retire = true,
            "--hard-delete" => args.hard_delete = true,
            "--detach-open" => args.detach_open = true,
            "--config" => args.config = PathBuf::from(next_value(&mut iter, "--config")?),
            "--slug" => args.slug = Some(next_value(&mut iter, "--slug")?.to_string()),
            "--host" => args.host = Some(next_value(&mut iter, "--host")?.to_string()),
            "--server" => args.server = Some(next_value(&mut iter, "--server")?.to_string()),
            "--token-file" => {
                args.token_file = Some(next_value(&mut iter, "--token-file")?.to_string())
            }
            "--keep" => {
                let value = next_value(&mut iter, "--keep")?;
                args.keep.extend(split_keep(value));
            }
            other if other.starts_with("--config=") => {
                args.config = PathBuf::from(&other["--config=".len()..])
            }
            other if other.starts_with("--slug=") => {
                args.slug = Some(other["--slug=".len()..].to_string())
            }
            other if other.starts_with("--host=") => {
                args.host = Some(other["--host=".len()..].to_string())
            }
            other if other.starts_with("--server=") => {
                args.server = Some(other["--server=".len()..].to_string())
            }
            other if other.starts_with("--token-file=") => {
                args.token_file = Some(other["--token-file=".len()..].to_string())
            }
            other if other.starts_with("--keep=") => {
                args.keep.extend(split_keep(&other["--keep=".len()..]))
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown flag for provision labels: {other}"));
            }
            other => return Err(format!("unexpected argument for provision labels: {other}")),
        }
    }
    if args.apply && args.dry_run {
        return Err("--apply and --dry-run are mutually exclusive".to_string());
    }
    if args.apply && args.audit {
        return Err("--audit and --apply are mutually exclusive".to_string());
    }
    if args.hard_delete && !args.retire {
        return Err("--hard-delete needs --retire".to_string());
    }
    if args.detach_open && !args.retire {
        return Err("--detach-open needs --retire".to_string());
    }
    if args.retire && args.audit {
        return Err("--audit and --retire are mutually exclusive".to_string());
    }
    Ok(args)
}

fn next_value<'a>(iter: &mut std::slice::Iter<'a, String>, flag: &str) -> Result<&'a str, String> {
    iter.next()
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} needs a value"))
}

/// Percent-encode one query/path component (`urllib.parse.quote` with the unreserved set).
pub(crate) fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn split_keep(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

pub(crate) fn command(arguments: &[String]) -> i32 {
    match parse(arguments) {
        Ok(args) if args.help => {
            print!("{USAGE}");
            EXIT_OK
        }
        Ok(args) => match execute(&args) {
            Ok(outcome) => emit(&outcome),
            Err(message) => usage_exit(&message),
        },
        Err(message) => usage_exit(&message),
    }
}

fn fail(stdout: String, message: &str, exit: i32) -> Outcome {
    Outcome {
        exit,
        stdout,
        stderr: format!("provision labels: {message}\n"),
    }
}

fn execute(args: &Args) -> Result<Outcome, String> {
    let env = cli::process_env();
    let home = cli::home_dir(&env).unwrap_or_else(|| PathBuf::from(""));
    if !args.config.exists() {
        return Ok(fail(
            String::new(),
            &format!(
                "config not found: {} (run from the repository root)",
                args.config.display()
            ),
            EXIT_USAGE,
        ));
    }
    let config = match cli::load_json(&args.config) {
        Ok(value) => value,
        Err(message) => return Ok(fail(String::new(), &message, EXIT_USAGE)),
    };
    if !config.is_object() {
        return Ok(fail(
            String::new(),
            &format!("{} is not a JSON object", args.config.display()),
            EXIT_USAGE,
        ));
    }
    let hosting = config.get("hosting");
    let kind = cli::config_string(hosting.and_then(|hosting| hosting.get("kind"))).to_lowercase();
    let host = match kind.as_str() {
        "github" => Host::Github,
        "gitea" => Host::Gitea,
        other => {
            return Ok(fail(
                String::new(),
                &format!("hosting.kind must be github or gitea, got: {other}"),
                EXIT_USAGE,
            ));
        }
    };
    if let Some(requested) = &args.host {
        if requested != host.as_str() {
            return Ok(fail(
                String::new(),
                &format!(
                    "--host {requested} conflicts with .crafty.json hosting.kind {}",
                    host.as_str()
                ),
                EXIT_USAGE,
            ));
        }
    }
    if !truthy(
        config
            .get("workflow")
            .and_then(|workflow| workflow.get("enabled")),
    ) {
        return Ok(fail(
            String::new(),
            "workflow.enabled is false: the label lifecycle needs the default 2.0 pack",
            EXIT_USAGE,
        ));
    }
    let url = crate::provision::nested_string(&config, &["hosting", "url"]);
    let slug = match crate::provision::resolve_slug(host, &url, args.slug.as_deref()) {
        Ok(slug) => slug,
        Err(message) => return Ok(fail(String::new(), &message, EXIT_USAGE)),
    };
    let (_owner, _repo) = split_slug(&slug);
    let server = match &args.server {
        Some(server) => server.clone(),
        None => env.get("GITEA_SERVER").cloned().unwrap_or_default(),
    };
    let client: Box<dyn LabelHost> = match host {
        Host::Gitea => {
            if server.is_empty() {
                return Ok(fail(
                    String::new(),
                    "--server or GITEA_SERVER is required",
                    EXIT_USAGE,
                ));
            }
            let resolved = match creds::resolve_admin_token(
                &config,
                &env,
                &home,
                args.token_file.as_deref(),
            ) {
                Ok(resolved) => resolved,
                Err(message) => return Ok(fail(String::new(), &message, EXIT_USAGE)),
            };
            let Some(token) = resolved.value.clone() else {
                let mut stdout = String::new();
                for message in &resolved.errors {
                    stdout.push_str(&format!("  credential warning: {message}\n"));
                }
                stdout.push_str(&format!(
                    "provision labels: {slug} on {server}\n\
                     provision labels: no instance admin credential found\n\
                     {ADMIN_SOURCES}\n\
                     then rerun: crafty provision labels --host gitea --apply\n"
                ));
                return Ok(Outcome {
                    exit: EXIT_USAGE,
                    stdout,
                    stderr: String::new(),
                });
            };
            for message in &resolved.errors {
                eprintln!("provision labels: credential warning: {message}");
            }
            let session = match TeaSession::open(&server, &token) {
                Ok(session) => session,
                Err(message) => return Ok(fail(String::new(), &message, EXIT_USAGE)),
            };
            Box::new(gitea::GiteaHost::new(slug.clone(), session))
        }
        Host::Github => match github::GithubHost::new(slug.clone()) {
            Ok(host) => Box::new(host),
            Err(message) => return Ok(fail(String::new(), &message, EXIT_USAGE)),
        },
    };
    let expected = labels::expected_labels(&config, host);
    let retired = labels::manifest().retired_for(host);
    let header = house_header(&slug, host, &expected);
    if args.retire {
        retire_flow(client.as_ref(), args, &header, &retired, &args.config)
    } else if args.apply {
        apply_flow(client.as_ref(), header, &expected)
    } else {
        audit_flow(client.as_ref(), header, &expected, &retired, &args.keep)
    }
}

const ADMIN_SOURCES: &str = "\
  use an admin token: GITEA_ADMIN_TOKEN, CRAFTY_GITEA_ADMIN_TOKEN, \
  ~/.config/crafty/gitea-admin-token, or an owner file under ~/.config/gitea/ (mode 600)";
fn split_slug(slug: &str) -> (String, String) {
    let parts: Vec<&str> = slug.split('/').filter(|part| !part.is_empty()).collect();
    if parts.len() >= 2 {
        (
            parts[parts.len() - 2].to_string(),
            parts[parts.len() - 1].to_string(),
        )
    } else {
        (slug.to_string(), String::new())
    }
}

/// Header lines shared by every report.
fn house_header(slug: &str, host: Host, expected: &[ManifestLabel]) -> String {
    format!(
        "{slug} host={} expected={} manifest={} digest={}",
        host.as_str(),
        expected.len(),
        labels::manifest().manifest_version,
        labels::manifest_digest()
    )
}

// --------------------------------------------------------------------------- audit

#[derive(Debug, Default)]
struct Audit {
    missing: Vec<ManifestLabel>,
    drift: Vec<(RemoteLabel, Vec<&'static str>)>,
    retired: Vec<RetiredLabel>,
    kept: Vec<RetiredLabel>,
    unmanaged: Vec<String>,
    archived_active: Vec<String>,
}

impl Audit {
    fn actionable(&self) -> usize {
        self.missing.len() + self.drift.len() + self.retired.len()
    }
}

fn audit(
    client: &dyn LabelHost,
    expected: &[ManifestLabel],
    retired: &[&RetiredLabel],
    keep: &[String],
) -> Result<Audit, String> {
    let remote = client.list_labels()?;
    let mut report = Audit::default();
    for label in expected {
        match remote.iter().find(|remote| remote.name == label.name) {
            None => report.missing.push(label.clone()),
            Some(found) => {
                let mut fields = Vec::new();
                if found.color.to_lowercase() != label.color.to_lowercase() {
                    fields.push("color");
                }
                if found.description != label.description {
                    fields.push("description");
                }
                if found.archived {
                    fields.push("archived");
                    report.archived_active.push(found.name.clone());
                }
                if !fields.is_empty() {
                    report.drift.push((found.clone(), fields));
                }
            }
        }
    }
    let retired_names: Vec<&str> = retired.iter().map(|label| label.name.as_str()).collect();
    for label in retired {
        // A retired label that is already archived is the completed state, not residue.
        if let Some(found) = remote
            .iter()
            .find(|remote| remote.name == label.name && !remote.archived)
        {
            let _ = found;
            if keep.iter().any(|keep| keep == &label.name) {
                report.kept.push((*label).clone());
            } else {
                report.retired.push((*label).clone());
            }
        }
    }
    for found in &remote {
        let managed = expected.iter().any(|label| label.name == found.name)
            || retired_names.iter().any(|name| *name == found.name);
        if !managed {
            report.unmanaged.push(found.name.clone());
        }
    }
    report.unmanaged.sort();
    Ok(report)
}

fn audit_flow(
    client: &dyn LabelHost,
    header: String,
    expected: &[ManifestLabel],
    retired: &[&RetiredLabel],
    keep: &[String],
) -> Result<Outcome, String> {
    let report = audit(client, expected, retired, keep)?;
    let mut stdout = format!("provision labels: AUDIT {header}\n");
    stdout.push_str(&format!(
        "  expected {}; missing {}; drift {}; retired {}; kept {}; unmanaged {}\n",
        expected.len(),
        report.missing.len(),
        report.drift.len(),
        report.retired.len(),
        report.kept.len(),
        report.unmanaged.len()
    ));
    if !report.missing.is_empty() {
        stdout.push_str(&format!(
            "  missing: {}\n",
            report
                .missing
                .iter()
                .map(|label| label.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    for (found, fields) in &report.drift {
        stdout.push_str(&format!(
            "  drift: {} ({})\n",
            found.name,
            fields.join(", ")
        ));
    }
    for label in &report.retired {
        stdout.push_str(&format!("  retired: {}", describe_retired(label)));
    }
    for label in &report.kept {
        stdout.push_str(&format!("  kept: {} (--keep)\n", label.name));
    }
    if !report.unmanaged.is_empty() {
        stdout.push_str(&format!("  unmanaged: {}\n", report.unmanaged.join(", ")));
    }
    if report.actionable() == 0 {
        stdout.push_str("provision labels: the host matches the manifest; nothing to do\n");
        return Ok(Outcome {
            exit: EXIT_OK,
            stdout,
            stderr: String::new(),
        });
    }
    stdout.push_str(&format!(
        "provision labels: {} finding(s); `--apply` fixes missing/drift, `--apply --retire` retires old labels\n",
        report.actionable()
    ));
    Ok(Outcome {
        exit: EXIT_FAIL,
        stdout,
        stderr: String::new(),
    })
}

fn describe_retired(label: &RetiredLabel) -> String {
    let replacement = label
        .replaced_by
        .as_deref()
        .map(|target| format!(" -> {target}"))
        .unwrap_or_default();
    format!(
        "{} ({}{}; scope {}; since {})\n",
        label.name,
        label.action.as_str(),
        replacement,
        label.scope().as_str(),
        label.since
    )
}

// --------------------------------------------------------------------------- apply

fn apply_flow(
    client: &dyn LabelHost,
    header: String,
    expected: &[ManifestLabel],
) -> Result<Outcome, String> {
    let mut stdout = format!("provision labels: APPLY {header}\n");
    let remote = client.list_labels()?;
    let mut created = 0usize;
    let mut updated = 0usize;
    for label in expected {
        match remote.iter().find(|remote| remote.name == label.name) {
            None => {
                if let Err(message) = client.create_label(label) {
                    return Ok(fail(stdout, &message, EXIT_FAIL));
                }
                stdout.push_str(&format!("  create label {}\n", label.name));
                created += 1;
            }
            Some(found) => {
                let mut fields = Vec::new();
                if found.color.to_lowercase() != label.color.to_lowercase() {
                    fields.push("color");
                }
                if found.description != label.description {
                    fields.push("description");
                }
                if found.archived {
                    fields.push("archived");
                }
                if fields.is_empty() {
                    continue;
                }
                if let Err(message) = client.update_label(found, label) {
                    return Ok(fail(stdout, &message, EXIT_FAIL));
                }
                stdout.push_str(&format!(
                    "  update label {} ({})\n",
                    label.name,
                    fields.join(", ")
                ));
                updated += 1;
            }
        }
    }
    // Verify the writes took effect; a host that silently ignores a field is a finding.
    let remaining = audit(client, expected, &[], &[])?;
    let remaining_findings = remaining.missing.len() + remaining.drift.len();
    stdout.push_str(&format!(
        "provision labels: applied {created} create(s), {updated} update(s); {remaining_findings} remaining finding(s)\n"
    ));
    Ok(Outcome {
        exit: if remaining_findings == 0 {
            EXIT_OK
        } else {
            EXIT_FAIL
        },
        stdout,
        stderr: String::new(),
    })
}

// --------------------------------------------------------------------------- retire

#[derive(Debug)]
struct RetireEntry {
    retired: RetiredLabel,
    remote: Option<RemoteLabel>,
    already_archived: bool,
    objects: Vec<ObjectRef>,
    add: usize,
    kept_stage: usize,
    replacement_present: bool,
    rename_conflict: bool,
}

fn same_axis(existing: &str, target: &str) -> bool {
    match target.split_once(':') {
        Some((prefix, _)) => existing.starts_with(&format!("{prefix}:")),
        None => existing == target,
    }
}

fn build_retire_plan(
    client: &dyn LabelHost,
    retired: &[&RetiredLabel],
    keep: &[String],
    detach_open: bool,
) -> Result<Vec<RetireEntry>, String> {
    let remote = client.list_labels()?;
    let mut entries = Vec::new();
    for label in retired {
        if keep.iter().any(|keep| keep == &label.name) {
            continue;
        }
        let found = remote
            .iter()
            .find(|remote| remote.name == label.name)
            .cloned();
        let replacement_present = label
            .replaced_by
            .as_deref()
            .is_some_and(|target| remote.iter().any(|remote| remote.name == target));
        let rename_conflict = matches!(label.action, RetireAction::Rename) && replacement_present;
        let already_archived = found.as_ref().is_some_and(|remote| remote.archived);
        let mut objects = Vec::new();
        if found.is_some() {
            // `--detach-open` always means the open objects; otherwise the registry scope decides.
            let scope = if matches!(label.action, RetireAction::Archive) && detach_open {
                RetireScope::Open
            } else {
                label.scope()
            };
            let needs_scan = matches!(label.action, RetireAction::Map | RetireAction::Detach)
                || (matches!(label.action, RetireAction::Archive) && detach_open);
            if needs_scan {
                objects = client.objects_with_label(&label.name, scope)?;
            }
        }
        let mut add = 0;
        let mut kept_stage = 0;
        if matches!(label.action, RetireAction::Map) {
            let target = label.replaced_by.as_deref().unwrap_or_default();
            for object in &objects {
                if object
                    .labels
                    .iter()
                    .any(|existing| same_axis(existing, target))
                {
                    kept_stage += 1;
                } else if !object.labels.iter().any(|existing| existing == target) {
                    add += 1;
                }
            }
        }
        entries.push(RetireEntry {
            retired: (*label).clone(),
            remote: found,
            already_archived,
            objects,
            add,
            kept_stage,
            replacement_present,
            rename_conflict,
        });
    }
    Ok(entries)
}

fn retire_flow(
    client: &dyn LabelHost,
    args: &Args,
    header: &str,
    retired: &[&RetiredLabel],
    config_path: &Path,
) -> Result<Outcome, String> {
    let entries = build_retire_plan(client, retired, &args.keep, args.detach_open)?;
    if !args.apply {
        let mut stdout = format!("provision labels: RETIRE PLAN {header} (dry-run)\n");
        for entry in &entries {
            stdout.push_str(&plan_line(entry, args.hard_delete));
        }
        if entries.is_empty() {
            stdout.push_str("  nothing to retire (no retired label is present; see --keep)\n");
        }
        stdout.push_str("provision labels: plan only; run `--apply --retire` to execute\n");
        return Ok(Outcome {
            exit: EXIT_OK,
            stdout,
            stderr: String::new(),
        });
    }
    let mut stdout = format!("provision labels: RETIRE {header}\n");
    let mut decisions: Vec<Value> = Vec::new();
    let mut owner_actions: Vec<String> = Vec::new();
    for entry in &entries {
        let label = &entry.retired;
        let Some(remote) = &entry.remote else {
            stdout.push_str(&format!("  {}: absent (nothing to do)\n", label.name));
            continue;
        };
        if entry.already_archived && !args.hard_delete && entry.objects.is_empty() {
            stdout.push_str(&format!(
                "  {}: already archived (nothing to do)\n",
                label.name
            ));
            continue;
        }
        match label.action {
            RetireAction::Rename => {
                let target = label.replaced_by.as_deref().unwrap_or_default();
                if entry.rename_conflict {
                    owner_actions.push(format!(
                        "{}: the replacement {target} already exists on the host; detach/archive the old label instead of renaming",
                        label.name
                    ));
                    continue;
                }
                let Some(target_label) = labels::manifest().label(target) else {
                    stdout.push_str(&format!(
                        "  {}: cannot rename; replacement {target} is not active\n",
                        label.name
                    ));
                    continue;
                };
                if let Err(message) = client.rename_label(remote, target_label) {
                    return Ok(fail(stdout, &message, EXIT_FAIL));
                }
                stdout.push_str(&format!("  {}: renamed to {target}\n", label.name));
                decisions.push(decision(&label.name, &format!("renamed to {target}")));
            }
            RetireAction::Map => {
                let target = label.replaced_by.as_deref().unwrap_or_default();
                if !entry.replacement_present {
                    owner_actions.push(format!(
                        "{}: replacement {target} is missing on the host; run `provision labels --apply` first, then rerun --retire",
                        label.name
                    ));
                    continue;
                }
                for object in &entry.objects {
                    let has_axis = object
                        .labels
                        .iter()
                        .any(|existing| same_axis(existing, target));
                    if !has_axis {
                        if let Err(message) = client.add_label(object, target) {
                            return Ok(fail(stdout, &message, EXIT_FAIL));
                        }
                    }
                    if let Err(message) = client.remove_label(object, remote) {
                        return Ok(fail(stdout, &message, EXIT_FAIL));
                    }
                }
                match finish_definition(client, label, remote, args.hard_delete) {
                    Ok(Finish::Archived) => {
                        stdout.push_str(&format!(
                            "  {}: mapped {} object(s) to {target} ({} added, {} kept their stage label); archived\n",
                            label.name,
                            entry.objects.len(),
                            entry.add,
                            entry.kept_stage
                        ));
                        decisions.push(decision(
                            &label.name,
                            &format!(
                                "mapped {} object(s) to {target} and archived",
                                entry.objects.len()
                            ),
                        ));
                    }
                    Ok(Finish::Deleted) => {
                        stdout.push_str(&format!(
                            "  {}: mapped {} object(s) to {target}; deleted\n",
                            label.name,
                            entry.objects.len()
                        ));
                        decisions.push(decision(
                            &label.name,
                            &format!(
                                "mapped {} object(s) to {target} and deleted",
                                entry.objects.len()
                            ),
                        ));
                    }
                    Ok(Finish::Unsupported(message)) => {
                        owner_actions.push(format!("{}: {message}", label.name));
                    }
                    Err(message) => return Ok(fail(stdout, &message, EXIT_FAIL)),
                }
            }
            RetireAction::Archive => {
                if args.detach_open {
                    for object in &entry.objects {
                        if let Err(message) = client.remove_label(object, remote) {
                            return Ok(fail(stdout, &message, EXIT_FAIL));
                        }
                    }
                }
                match finish_definition(client, label, remote, args.hard_delete) {
                    Ok(Finish::Archived) => {
                        let detached = if args.detach_open {
                            format!("; detached {} open object(s)", entry.objects.len())
                        } else {
                            String::new()
                        };
                        stdout.push_str(&format!("  {}: archived{}\n", label.name, detached));
                        decisions.push(decision(&label.name, &format!("archived{detached}")));
                    }
                    Ok(Finish::Deleted) => {
                        stdout.push_str(&format!("  {}: deleted\n", label.name));
                        decisions.push(decision(&label.name, "deleted"));
                    }
                    Ok(Finish::Unsupported(message)) => {
                        owner_actions.push(format!("{}: {message}", label.name));
                    }
                    Err(message) => return Ok(fail(stdout, &message, EXIT_FAIL)),
                }
            }
            RetireAction::Detach => {
                for object in &entry.objects {
                    if let Err(message) = client.remove_label(object, remote) {
                        return Ok(fail(stdout, &message, EXIT_FAIL));
                    }
                }
                match finish_definition(client, label, remote, args.hard_delete) {
                    Ok(Finish::Archived) => {
                        stdout.push_str(&format!(
                            "  {}: detached {} object(s) and archived\n",
                            label.name,
                            entry.objects.len()
                        ));
                        decisions.push(decision(
                            &label.name,
                            &format!("detached {} object(s) and archived", entry.objects.len()),
                        ));
                    }
                    Ok(Finish::Deleted) => {
                        stdout.push_str(&format!("  {}: detached and deleted\n", label.name));
                        decisions.push(decision(&label.name, "detached and deleted"));
                    }
                    Ok(Finish::Unsupported(message)) => {
                        owner_actions.push(format!("{}: {message}", label.name));
                    }
                    Err(message) => return Ok(fail(stdout, &message, EXIT_FAIL)),
                }
            }
            RetireAction::Delete => {
                match finish_definition(client, label, remote, args.hard_delete) {
                    Ok(Finish::Deleted) => {
                        stdout.push_str(&format!("  {}: deleted\n", label.name));
                        decisions.push(decision(&label.name, "deleted"));
                    }
                    Ok(Finish::Archived) => {
                        stdout.push_str(&format!(
                            "  {}: archived (delete without --hard-delete)\n",
                            label.name
                        ));
                        decisions.push(decision(&label.name, "archived"));
                    }
                    Ok(Finish::Unsupported(message)) => {
                        owner_actions.push(format!("{}: {message}", label.name));
                    }
                    Err(message) => return Ok(fail(stdout, &message, EXIT_FAIL)),
                }
            }
        }
    }
    for action in &owner_actions {
        stdout.push_str(&format!("  OWNER ACTION: {action}\n"));
    }
    if !decisions.is_empty() {
        match record_decisions(config_path, &decisions) {
            Ok(Some(message)) => stdout.push_str(&format!("  {message}\n")),
            Ok(None) => {}
            Err(message) => {
                return Ok(fail(
                    stdout,
                    &format!("cannot record decisions: {message}"),
                    EXIT_FAIL,
                ))
            }
        }
    }
    stdout.push_str(&format!(
        "provision labels: retired {} label(s); {} owner action(s)\n",
        entries
            .iter()
            .filter(|entry| entry.remote.is_some()
                && (!entry.already_archived || !entry.objects.is_empty()))
            .count(),
        owner_actions.len()
    ));
    Ok(Outcome {
        exit: EXIT_OK,
        stdout,
        stderr: String::new(),
    })
}

enum Finish {
    Archived,
    Deleted,
    Unsupported(String),
}

fn finish_definition(
    client: &dyn LabelHost,
    label: &RetiredLabel,
    remote: &RemoteLabel,
    hard_delete: bool,
) -> Result<Finish, String> {
    if hard_delete {
        client.delete_label(remote)?;
        return Ok(Finish::Deleted);
    }
    match client.archive_label(remote)? {
        true => Ok(Finish::Archived),
        false => Ok(Finish::Unsupported(format!(
            "{} could not be archived by this host; delete it in the host UI or rerun with --hard-delete",
            label.name
        ))),
    }
}

fn plan_line(entry: &RetireEntry, hard_delete: bool) -> String {
    let label = &entry.retired;
    if entry.already_archived && !hard_delete && entry.objects.is_empty() {
        return format!("  {}: already archived (nothing to do)\n", label.name);
    }
    let finish = if hard_delete {
        "delete (hard)"
    } else {
        "archive"
    };
    match label.action {
        RetireAction::Rename => format!(
            "  {}: rename -> {} (definition in place; associations survive)\n",
            label.name,
            label.replaced_by.as_deref().unwrap_or("?")
        ),
        RetireAction::Map => format!(
            "  {}: map -> {} on {} {} object(s) ({} add the replacement, {} keep an existing stage label); then {finish}\n",
            label.name,
            label.replaced_by.as_deref().unwrap_or("?"),
            entry.objects.len(),
            label.scope().as_str(),
            entry.add,
            entry.kept_stage
        ),
        RetireAction::Archive => {
            if entry.objects.is_empty() {
                format!("  {}: {} (scope {}; associations kept as history)\n", label.name, finish, label.scope().as_str())
            } else {
                format!(
                    "  {}: detach {} {} object(s), then {finish}\n",
                    label.name,
                    entry.objects.len(),
                    label.scope().as_str()
                )
            }
        }
        RetireAction::Detach => format!(
            "  {}: detach {} {} object(s), then {finish}\n",
            label.name,
            entry.objects.len(),
            label.scope().as_str()
        ),
        RetireAction::Delete => format!("  {}: delete (hard)\n", label.name),
    }
}

fn decision(name: &str, detail: &str) -> Value {
    serde_json::json!({
        "date": today(),
        "item": format!("labels: {name}"),
        "choice": "sync",
        "detail": format!("provision labels --retire: {detail}"),
        "revisit": "never",
    })
}

fn today() -> String {
    // No chrono dependency (the ADR froze the crate's dependency set): convert the Unix day count to
    // a civil date with Howard Hinnant's algorithm, so the recorded decision date is host-independent.
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    civil_date((seconds / 86_400) as i64)
}

fn civil_date(days: i64) -> String {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

fn record_decisions(config_path: &Path, decisions: &[Value]) -> Result<Option<String>, String> {
    let text = std::fs::read_to_string(config_path)
        .map_err(|error| format!("cannot read {}: {error}", config_path.display()))?;
    let edit = crate::host_provision::json_edit::append_upgrade_decisions(&text, decisions)?;
    match edit {
        crate::host_provision::json_edit::Edit::Changed(updated) => {
            // Never write a config that no longer parses: the edit helper preserves owner formatting,
            // so a textual edit bug must be a blocking condition, not a silent corrupt file.
            if serde_json::from_str::<Value>(&updated).is_err() {
                return Err(
                    "the decision edit produced invalid JSON; .crafty.json was not written"
                        .to_string(),
                );
            }
            std::fs::write(config_path, updated)
                .map_err(|error| format!("cannot write {}: {error}", config_path.display()))?;
            Ok(Some(format!(
                "recorded {} decision(s) in {} upgrades.decisions",
                decisions.len(),
                config_path.display()
            )))
        }
        crate::host_provision::json_edit::Edit::AlreadyTrue => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;

    use super::*;

    #[derive(Default)]
    struct FakeHost {
        labels: RefCell<Vec<RemoteLabel>>,
        objects: RefCell<Vec<ObjectRef>>,
    }

    impl FakeHost {
        fn with_label(name: &str, archived: bool) -> Self {
            FakeHost::default().push_label(name, archived)
        }

        fn push_label(self, name: &str, archived: bool) -> Self {
            let id = self.labels.borrow().len() + 1;
            self.labels.borrow_mut().push(RemoteLabel {
                id: id.to_string(),
                name: name.to_string(),
                color: "ededed".to_string(),
                description: String::new(),
                archived,
            });
            self
        }

        fn with_object(self, number: u64, labels_in_object: &[&str]) -> Self {
            self.objects.borrow_mut().push(ObjectRef {
                number,
                labels: labels_in_object
                    .iter()
                    .map(|name| name.to_string())
                    .collect(),
            });
            self
        }

        fn label_names(&self) -> Vec<String> {
            self.labels
                .borrow()
                .iter()
                .map(|label| label.name.clone())
                .collect()
        }
    }

    impl LabelHost for FakeHost {
        fn list_labels(&self) -> Result<Vec<RemoteLabel>, String> {
            Ok(self.labels.borrow().clone())
        }
        fn create_label(&self, label: &ManifestLabel) -> Result<(), String> {
            let id = self.labels.borrow().len() + 1;
            self.labels.borrow_mut().push(RemoteLabel {
                id: id.to_string(),
                name: label.name.clone(),
                color: label.color.clone(),
                description: label.description.clone(),
                archived: false,
            });
            Ok(())
        }
        fn update_label(&self, remote: &RemoteLabel, label: &ManifestLabel) -> Result<(), String> {
            if let Some(found) = self
                .labels
                .borrow_mut()
                .iter_mut()
                .find(|found| found.name == remote.name)
            {
                found.color = label.color.clone();
                found.description = label.description.clone();
                found.archived = false;
            }
            Ok(())
        }
        fn rename_label(&self, remote: &RemoteLabel, label: &ManifestLabel) -> Result<(), String> {
            if let Some(found) = self
                .labels
                .borrow_mut()
                .iter_mut()
                .find(|found| found.name == remote.name)
            {
                found.name = label.name.clone();
                found.color = label.color.clone();
                found.description = label.description.clone();
            }
            Ok(())
        }
        fn archive_label(&self, remote: &RemoteLabel) -> Result<bool, String> {
            if let Some(found) = self
                .labels
                .borrow_mut()
                .iter_mut()
                .find(|found| found.name == remote.name)
            {
                found.archived = true;
            }
            Ok(true)
        }
        fn delete_label(&self, remote: &RemoteLabel) -> Result<(), String> {
            self.labels
                .borrow_mut()
                .retain(|found| found.name != remote.name);
            Ok(())
        }
        fn objects_with_label(
            &self,
            name: &str,
            _scope: RetireScope,
        ) -> Result<Vec<ObjectRef>, String> {
            Ok(self
                .objects
                .borrow()
                .iter()
                .filter(|object| object.labels.iter().any(|label| label == name))
                .cloned()
                .collect())
        }
        fn add_label(&self, object: &ObjectRef, name: &str) -> Result<(), String> {
            if let Some(found) = self
                .objects
                .borrow_mut()
                .iter_mut()
                .find(|found| found.number == object.number)
            {
                if !found.labels.iter().any(|label| label == name) {
                    found.labels.push(name.to_string());
                }
            }
            Ok(())
        }
        fn remove_label(&self, object: &ObjectRef, remote: &RemoteLabel) -> Result<(), String> {
            if let Some(found) = self
                .objects
                .borrow_mut()
                .iter_mut()
                .find(|found| found.number == object.number)
            {
                found.labels.retain(|label| label != &remote.name);
            }
            Ok(())
        }
    }

    fn object_labels(host: &FakeHost, number: u64) -> Vec<String> {
        host.objects
            .borrow()
            .iter()
            .find(|object| object.number == number)
            .map(|object| object.labels.clone())
            .unwrap_or_default()
    }

    fn test_args(apply: bool) -> Args {
        Args {
            host: None,
            config: PathBuf::from(".crafty.json"),
            slug: None,
            server: None,
            token_file: None,
            apply,
            dry_run: false,
            audit: false,
            retire: true,
            hard_delete: false,
            detach_open: false,
            keep: Vec::new(),
            help: false,
        }
    }

    fn decision_config(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "crafty-label-decisions-{}-{name}.json",
            std::process::id()
        ));
        std::fs::write(
            &path,
            "{\"slug\": \"demo\", \"upgrades\": {\"decisions\": []}}\n",
        )
        .expect("write decision config");
        path
    }

    fn github() -> Vec<labels::LabelHost> {
        vec![labels::LabelHost::Github]
    }

    fn retired(
        name: &str,
        action: RetireAction,
        replaced_by: Option<&str>,
        scope: Option<RetireScope>,
    ) -> RetiredLabel {
        RetiredLabel {
            name: name.to_string(),
            since: "2.1.0".to_string(),
            action,
            replaced_by: replaced_by.map(str::to_string),
            scope,
            hosts: github(),
            note: None,
        }
    }

    #[test]
    fn retire_renames_the_definition_in_place() {
        let host = FakeHost::with_label("in progress", false);
        let entry = retired(
            "in progress",
            RetireAction::Rename,
            Some("stage:building"),
            None,
        );
        let config = decision_config("rename");
        let outcome =
            retire_flow(&host, &test_args(true), "hdr", &[&entry], &config).expect("retire");
        assert_eq!(outcome.exit, EXIT_OK, "{}", outcome.stdout);
        assert_eq!(host.label_names(), vec!["stage:building".to_string()]);
        let _ = std::fs::remove_file(config);
    }

    #[test]
    fn retire_detach_removes_open_objects_and_archives() {
        let host = FakeHost::with_label("ci", false).with_object(1, &["ci", "bug"]);
        let entry = retired("ci", RetireAction::Detach, None, Some(RetireScope::Open));
        let config = decision_config("detach");
        let outcome =
            retire_flow(&host, &test_args(true), "hdr", &[&entry], &config).expect("retire");
        assert_eq!(outcome.exit, EXIT_OK, "{}", outcome.stdout);
        assert_eq!(object_labels(&host, 1), vec!["bug".to_string()]);
        assert!(host
            .labels
            .borrow()
            .iter()
            .any(|label| label.name == "ci" && label.archived));
        let _ = std::fs::remove_file(config);
    }

    #[test]
    fn retire_detach_open_clears_the_label_before_archiving() {
        let host = FakeHost::with_label("gate:release", false).with_object(7, &["gate:release"]);
        let entry = retired(
            "gate:release",
            RetireAction::Archive,
            None,
            Some(RetireScope::All),
        );
        let mut args = test_args(true);
        args.detach_open = true;
        let config = decision_config("detach-open");
        let outcome = retire_flow(&host, &args, "hdr", &[&entry], &config).expect("retire");
        assert_eq!(outcome.exit, EXIT_OK, "{}", outcome.stdout);
        assert!(object_labels(&host, 7).is_empty());
        assert!(host
            .labels
            .borrow()
            .iter()
            .any(|label| label.name == "gate:release" && label.archived));
        let _ = std::fs::remove_file(config);
    }

    #[test]
    fn detach_open_still_cleans_an_archived_label() {
        let host = FakeHost::with_label("gate:release", true).with_object(9, &["gate:release"]);
        let entry = retired(
            "gate:release",
            RetireAction::Archive,
            None,
            Some(RetireScope::All),
        );
        let mut args = test_args(true);
        args.detach_open = true;
        let config = decision_config("archived-detach-open");
        let outcome = retire_flow(&host, &args, "hdr", &[&entry], &config).expect("retire");
        assert_eq!(outcome.exit, EXIT_OK, "{}", outcome.stdout);
        assert!(object_labels(&host, 9).is_empty(), "{}", outcome.stdout);
        assert!(
            outcome.stdout.contains("retired 1 label(s)"),
            "{}",
            outcome.stdout
        );
        let _ = std::fs::remove_file(config);
    }

    #[test]
    fn retire_plan_reports_detach_open_work_for_an_archived_label() {
        let host = FakeHost::with_label("gate:release", true).with_object(3, &["gate:release"]);
        let entry = retired(
            "gate:release",
            RetireAction::Archive,
            None,
            Some(RetireScope::All),
        );
        let mut args = test_args(false);
        args.detach_open = true;
        let config = decision_config("archived-plan");
        let outcome = retire_flow(&host, &args, "hdr", &[&entry], &config).expect("plan");
        assert_eq!(outcome.exit, EXIT_OK, "{}", outcome.stdout);
        assert!(
            outcome.stdout.contains("detach 1 all object(s)"),
            "{}",
            outcome.stdout
        );
        assert!(
            !outcome.stdout.contains("nothing to do"),
            "{}",
            outcome.stdout
        );
        let _ = std::fs::remove_file(config);
    }

    #[test]
    fn retire_is_idempotent_for_an_archived_label() {
        let host = FakeHost::with_label("gate:release", true);
        let entry = retired(
            "gate:release",
            RetireAction::Archive,
            None,
            Some(RetireScope::All),
        );
        let config = decision_config("already-archived");
        let outcome =
            retire_flow(&host, &test_args(true), "hdr", &[&entry], &config).expect("retire");
        assert_eq!(outcome.exit, EXIT_OK, "{}", outcome.stdout);
        assert!(
            outcome.stdout.contains("already archived"),
            "{}",
            outcome.stdout
        );
        let text = std::fs::read_to_string(&config).expect("config");
        assert!(
            text.contains("\"decisions\": []"),
            "no duplicate decision: {text}"
        );
        let _ = std::fs::remove_file(config);
    }

    #[test]
    fn argument_parsing_rejects_conflicts() {
        assert!(parse(&["--apply".into(), "--audit".into()]).is_err());
        assert!(parse(&["--hard-delete".into()]).is_err());
        assert!(parse(&["--detach-open".into()]).is_err());
        assert!(parse(&["--retire".into(), "--audit".into()]).is_err());
        let args = parse(&[
            "--retire".into(),
            "--apply".into(),
            "--keep".into(),
            "a,b".into(),
        ])
        .expect("parse");
        assert!(args.retire && args.apply);
        assert_eq!(args.keep, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn civil_date_conversion_matches_known_days() {
        // 1970-01-01, 2024-02-29 and 2026-12-07 are known Unix day counts.
        for (days, expected) in [
            (0, "1970-01-01"),
            (19_782, "2024-02-29"),
            (20_794, "2026-12-07"),
        ] {
            assert_eq!(civil_date(days), expected);
        }
    }

    #[test]
    fn axis_detection_keeps_exactly_one_stage_label() {
        assert!(same_axis("stage:planned", "stage:building"));
        assert!(!same_axis("hold:info", "stage:building"));
        assert!(same_axis("blocked", "blocked"));
    }
}
