//! `crafty release` — Gitea release provisioning through the `tea` CLI (Phase F4).
//!
//! Replaces the two `urllib` heredocs in `crafty/templates/collab/gitea/release.yml` and the
//! paginated commit-status verifier in `release-gate.yml`. The toolkit stays free of HTTP/TLS: every
//! call is a `tea api` / `tea releases` subprocess with the login the workflow's `tea-setup` step
//! registered, so the credential never reaches an argv or a Rust HTTP client.
//!
//! - `check`: refuse an existing **published** release for the tag, note a reusable **draft**
//!   (prints the old line and records its id in `.release-id`), pass when the tag has no release.
//! - `create`: create the draft with the release notes (`{{VERSION}}` = tag) and the sorted
//!   artifacts + `SHA256SUMS.txt`; a draft from a previous failed run is **reused** and only the
//!   missing assets are attached, so a re-run fixes a partial upload instead of needing a manual
//!   delete.
//! - `status`: verify the recorded aggregate CI commit status on the tag's commit (pages the status
//!   list, matches the context, takes the newest status by id, fails closed).
//!
//! The inline Python remains the semantic baseline. `tests/release.rs` replays the extracted old
//! behavior (fixtures captured from the template history at HEAD before Phase F4) against a fake
//! `tea` that serves the same JSON; the documented divergences are the transport (`tea` subprocess)
//! and the per-asset lines that no longer have an HTTP status to print.

mod args;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::host;
use crate::pyjson::{py_repr, py_str, py_truthy};
use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};

use args::{Args, Mode, UsageError, CHECK_USAGE, CREATE_USAGE, MAIN_USAGE, STATUS_USAGE};

/// One captured outcome of a command invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub exit: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Outcome {
    fn fail(message: impl Into<String>) -> Self {
        Outcome {
            exit: EXIT_FAIL,
            stdout: String::new(),
            stderr: format!("{}\n", message.into()),
        }
    }

    fn ok(stdout: impl Into<String>) -> Self {
        Outcome {
            exit: EXIT_OK,
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }
}

/// A host-CLI call: `(exit code, stdout, stderr)`; the error is a printable transport failure.
type Runner<'a> = &'a dyn Fn(&[String]) -> Result<(i32, String, String), String>;

/// Run the subcommand, print its output and return the process exit code.
pub fn command(arguments: &[String]) -> i32 {
    let outcome = execute(arguments);
    print!("{}", outcome.stdout);
    eprint!("{}", outcome.stderr);
    outcome.exit
}

pub fn execute(arguments: &[String]) -> Outcome {
    let parsed = match args::parse_args(arguments) {
        Ok(parsed) => parsed,
        Err(UsageError(message)) => {
            return Outcome {
                exit: EXIT_USAGE,
                stdout: String::new(),
                stderr: format!("crafty release: {message}\n"),
            };
        }
    };
    if parsed.help {
        let usage = match parsed.mode {
            Some(Mode::Check) => CHECK_USAGE,
            Some(Mode::Create) => CREATE_USAGE,
            Some(Mode::Status) => STATUS_USAGE,
            None => MAIN_USAGE,
        };
        return Outcome {
            exit: EXIT_OK,
            stdout: usage.to_string(),
            stderr: String::new(),
        };
    }
    let env = crate::cli::process_env();
    let runner = |command: &[String]| -> Result<(i32, String, String), String> {
        host::run_command(command)
            .map(|output| (output.code, output.stdout, output.stderr))
            .map_err(|error| error.report_message())
    };
    match parsed.mode {
        Some(Mode::Check) => check(&parsed, &env, &runner),
        Some(Mode::Create) => create(&parsed, &env, &runner),
        Some(Mode::Status) => status(&parsed, &env, &runner),
        None => Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!("crafty release: {MAIN_USAGE}"),
        },
    }
}

// --------------------------------------------------------------------------- shared plumbing

fn repo_of(args: &Args, env: &BTreeMap<String, String>) -> Result<String, Outcome> {
    if let Some(repo) = args.repo.clone().filter(|value| !value.trim().is_empty()) {
        return Ok(repo);
    }
    for name in ["GITEA_REPO", "GITHUB_REPOSITORY"] {
        if let Some(value) = env
            .get(name)
            .cloned()
            .filter(|value| !value.trim().is_empty())
        {
            return Ok(value);
        }
    }
    Err(Outcome {
        exit: EXIT_USAGE,
        stdout: String::new(),
        stderr: "crafty release: --repo is required (or set GITEA_REPO/GITHUB_REPOSITORY)\n"
            .to_string(),
    })
}

fn host_of(args: &Args) -> Result<(), Outcome> {
    match args.host.as_deref() {
        None | Some("gitea") => Ok(()),
        Some(other) => Err(Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!(
                "crafty release: host `{other}` is not supported; GitHub releases use `gh release`\n"
            ),
        }),
    }
}

/// Percent-encode a path segment (the Python `urllib.parse.quote(value, safe="")` contract).
pub(crate) fn percent_encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte as char);
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// The last line the host CLI wrote (stderr first, like the crate's other adapters).
fn last_line(stdout: &str, stderr: &str) -> String {
    for text in [stderr, stdout] {
        if let Some(line) = text.lines().rev().find(|line| !line.trim().is_empty()) {
            return line.trim().to_string();
        }
    }
    String::new()
}

fn tea_api(runner: Runner<'_>, path: &str) -> Result<(i32, String, String), String> {
    runner(&[
        "tea".to_string(),
        "api".to_string(),
        "--include".to_string(),
        path.to_string(),
    ])
}

/// The error for a `tea api --include` answer whose HTTP status is a failure, if any. `tea` exits 0
/// on 4xx/5xx, so the status block, not the exit code, decides whether the call succeeded.
fn http_status_error(stdout: &str, stderr: &str) -> Option<String> {
    let status = host::tea_http_status(stdout, stderr)?;
    (status >= 400).then(|| host::tea_status_error(status, stdout, stderr))
}

/// Parse one JSON payload, with the Python `json.loads` error wording on failure.
fn parse_json(text: &str, context: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(text).map_err(|error| {
        format!(
            "cannot parse {context}: {}",
            crate::pyjson::python_json_error(&error, text)
        )
    })
}

/// `GET /repos/{repo}/releases/tags/{tag}`: `Ok(None)` for a 404, `Ok(Some(release))` otherwise.
fn release_by_tag(runner: Runner<'_>, repo: &str, tag: &str) -> Result<Option<Value>, String> {
    let path = format!("/repos/{repo}/releases/tags/{}", percent_encode(tag));
    let (code, stdout, stderr) = tea_api(runner, &path)?;
    let status = host::tea_http_status(&stdout, &stderr);
    if status == Some(404) {
        return Ok(None);
    }
    if let Some(message) = http_status_error(&stdout, &stderr) {
        return Err(format!("cannot read the release for {tag}: {message}"));
    }
    if code != 0 {
        return Err(format!(
            "cannot read the release for {tag}: {}",
            last_line(&stdout, &stderr)
        ));
    }
    let release = parse_json(&stdout, &format!("the release for {tag}"))?;
    Ok(Some(release))
}

/// Paginate a host JSON list endpoint (`limit=50`) up to 20 pages.
fn paginate(runner: Runner<'_>, base: &str, what: &str) -> Result<Vec<Value>, String> {
    let mut items = Vec::new();
    for page in 1..=20 {
        let separator = if base.contains('?') { '&' } else { '?' };
        let path = format!("{base}{separator}limit=50&page={page}");
        let (code, stdout, stderr) = tea_api(runner, &path)?;
        if let Some(message) = http_status_error(&stdout, &stderr) {
            return Err(format!("cannot read {what}: {message}"));
        }
        if code != 0 {
            return Err(format!(
                "cannot read {what}: {}",
                last_line(&stdout, &stderr)
            ));
        }
        let value = parse_json(&stdout, what)?;
        let batch = match value {
            Value::Array(items) => items,
            other => {
                return Err(format!("unexpected {what} list: {}", py_repr(&other)));
            }
        };
        let short = batch.len() < 50;
        items.extend(batch);
        if short {
            return Ok(items);
        }
    }
    Err(format!(
        "more than 1000 {what}: narrow the lookup or check the API"
    ))
}

fn truthy_draft(release: &Value) -> bool {
    release.get("draft").map(py_truthy).unwrap_or(false)
}

fn release_id(release: &Value) -> Option<String> {
    release
        .get("id")
        .filter(|value| py_truthy(value))
        .map(py_str)
}

// --------------------------------------------------------------------------- check

fn check(args: &Args, env: &BTreeMap<String, String>, runner: Runner<'_>) -> Outcome {
    if let Err(outcome) = host_of(args) {
        return outcome;
    }
    let Some(tag) = args.tag.clone().or_else(|| env.get("TAG").cloned()) else {
        return Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!("crafty release: {CHECK_USAGE}"),
        };
    };
    let repo = match repo_of(args, env) {
        Ok(repo) => repo,
        Err(outcome) => return outcome,
    };
    let release = match release_by_tag(runner, &repo, &tag) {
        Ok(release) => release,
        Err(message) => return Outcome::fail(message),
    };
    let Some(release) = release else {
        if args.json {
            return Outcome::ok("{\"state\":\"absent\"}\n");
        }
        return Outcome::ok("");
    };
    let id = match release_id(&release) {
        Some(id) => id,
        None => {
            return Outcome::fail(format!(
                "cannot read the release for {tag}: the release has no id"
            ));
        }
    };
    if !truthy_draft(&release) {
        return Outcome::fail(format!(
            "a published release for {tag} already exists; publish a new version instead of moving a tag"
        ));
    }
    let id_file = args
        .id_file
        .clone()
        .unwrap_or_else(|| ".release-id".to_string());
    if !args.json {
        if let Err(error) = std::fs::write(&id_file, &id) {
            return Outcome::fail(format!(
                "cannot write {id_file}: {}",
                crate::pyjson::python_os_error(&error, &id_file)
            ));
        }
        return Outcome::ok(format!(
            "reusing the existing draft release {id} for {tag}\n"
        ));
    }
    let state = serde_json::json!({"state": "draft", "id": id});
    Outcome::ok(format!("{state}\n"))
}

// --------------------------------------------------------------------------- create

fn create(args: &Args, env: &BTreeMap<String, String>, runner: Runner<'_>) -> Outcome {
    if let Err(outcome) = host_of(args) {
        return outcome;
    }
    let Some(tag) = args.tag.clone().or_else(|| env.get("TAG").cloned()) else {
        return Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!("crafty release: {CREATE_USAGE}"),
        };
    };
    let repo = match repo_of(args, env) {
        Ok(repo) => repo,
        Err(outcome) => return outcome,
    };
    let dist = args.dist.clone().unwrap_or_else(|| "dist".to_string());
    let glob = args
        .artifact_glob
        .clone()
        .unwrap_or_else(|| "*".to_string());
    let mut artifacts: Vec<String> = args
        .artifact
        .iter()
        .filter(|path| Path::new(path).is_file())
        .cloned()
        .collect();
    if artifacts.is_empty() {
        return Outcome::fail(format!(
            "no release artifact matches {dist}/{glob}: fix the build or RELEASE_ARTIFACT_GLOB before creating a release"
        ));
    }
    artifacts.sort();
    let checksum = args
        .checksum
        .clone()
        .unwrap_or_else(|| format!("{dist}/SHA256SUMS.txt"));
    if !Path::new(&checksum).is_file() {
        return Outcome::fail(format!("{checksum} is missing: the checksum step failed"));
    }
    let mut assets = artifacts;
    assets.push(checksum);
    let notes_file = args
        .notes_file
        .clone()
        .unwrap_or_else(|| ".gitea/release-notes.md".to_string());
    let notes = render_notes(Path::new(&notes_file), &tag);
    let title = args.title.clone().unwrap_or_else(|| tag.clone());

    let existing = match release_by_tag(runner, &repo, &tag) {
        Ok(release) => release,
        Err(message) => return Outcome::fail(message),
    };
    let mut created_id: Option<String> = None;
    let mut reused_id: Option<String> = None;
    let mut lines = String::new();
    if let Some(release) = existing {
        if !truthy_draft(&release) {
            return Outcome::fail(format!(
                "a published release for {tag} already exists; publish a new version instead of moving a tag"
            ));
        }
        let Some(id) = release_id(&release) else {
            return Outcome::fail(format!(
                "cannot read the release for {tag}: the release has no id"
            ));
        };
        lines.push_str(&format!(
            "reusing the existing draft release {id} for {tag}\n"
        ));
        let asset_path = format!("/repos/{repo}/releases/{id}/assets");
        let existing_assets = match paginate(runner, &asset_path, "release assets") {
            Ok(items) => items
                .iter()
                .filter_map(|item| item.get("name").map(py_str))
                .collect::<BTreeSet<String>>(),
            Err(message) => return Outcome::fail(message),
        };
        for asset in &assets {
            let name = file_name(asset);
            if existing_assets.contains(&name) {
                lines.push_str(&format!(
                    "{name} is already attached to the draft; keeping the existing asset\n"
                ));
                continue;
            }
            match upload_asset(runner, &tag, asset) {
                Ok(()) => lines.push_str(&format!("attached {name}\n")),
                Err(message) => {
                    if duplicate_message(&message) {
                        lines.push_str(&format!(
                            "{name} is already attached to the draft; keeping the existing asset\n"
                        ));
                    } else {
                        return Outcome::fail(format!(
                            "upload of {name} failed: {message}; re-run after fixing the cause (the draft is reusable)"
                        ));
                    }
                }
            }
        }
        reused_id = Some(id);
    } else {
        let temp = match write_notes_temp(&notes) {
            Ok(path) => path,
            Err(message) => return Outcome::fail(message),
        };
        let mut command: Vec<String> = vec![
            "tea".to_string(),
            "releases".to_string(),
            "create".to_string(),
            "--tag".to_string(),
            tag.clone(),
            "--title".to_string(),
            title.clone(),
            "--note-file".to_string(),
            temp.to_string_lossy().into_owned(),
            "--draft".to_string(),
            "--output".to_string(),
            "json".to_string(),
        ];
        for asset in &assets {
            command.push("--asset".to_string());
            command.push(asset.clone());
        }
        let result = match runner(&command) {
            Ok(result) => result,
            Err(message) => return Outcome::fail(message),
        };
        let _ = std::fs::remove_file(&temp);
        if result.0 != 0 {
            return Outcome::fail(format!(
                "cannot create the draft release for {tag}: {}; re-run after fixing the cause (a draft is reusable)",
                last_line(&result.1, &result.2)
            ));
        }
        let release =
            parse_json(&result.1, &format!("the created release for {tag}")).unwrap_or(Value::Null);
        let id = release_id(&release);
        match &id {
            Some(id) => lines.push_str(&format!("draft release {id} created for {tag}\n")),
            None => lines.push_str(&format!("draft release created for {tag}\n")),
        }
        for asset in &assets {
            lines.push_str(&format!("attached {}\n", file_name(asset)));
        }
        created_id = id;
    }
    lines.push_str(&format!(
        "Draft release for {tag} created with {} asset(s). A human verifies the artifacts and SHA256SUMS.txt, then publishes.\n",
        assets.len()
    ));
    if args.json {
        let state = serde_json::json!({
            "state": if reused_id.is_some() { "reused" } else { "created" },
            "id": reused_id.clone().or(created_id.clone()),
            "assets": assets.iter().map(|asset| file_name(asset)).collect::<Vec<String>>(),
        });
        return Outcome::ok(format!("{state}\n"));
    }
    Outcome::ok(lines)
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// Render the release body: replace every `{{VERSION}}` with the tag, else a one-line body.
fn render_notes(path: &Path, tag: &str) -> String {
    match std::fs::read_to_string(path) {
        Ok(text) => text.replace("{{VERSION}}", tag),
        Err(_) => format!("Release {tag}\n"),
    }
}

fn duplicate_message(message: &str) -> bool {
    let text = message.to_lowercase();
    text.contains("409") || text.contains("422") || text.contains("already exists")
}

fn upload_asset(runner: Runner<'_>, tag: &str, asset: &str) -> Result<(), String> {
    let command = vec![
        "tea".to_string(),
        "releases".to_string(),
        "assets".to_string(),
        "create".to_string(),
        tag.to_string(),
        asset.to_string(),
    ];
    let (code, stdout, stderr) = runner(&command)?;
    if code == 0 {
        return Ok(());
    }
    Err(last_line(&stdout, &stderr))
}

/// Write the rendered notes to a private temporary file for `tea releases create --note-file`.
fn write_notes_temp(notes: &str) -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let count = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "crafty-release-notes-{}-{count}-{nanos}.md",
        std::process::id()
    ));
    std::fs::write(&path, notes)
        .map_err(|error| format!("cannot write the release notes: {error}"))?;
    Ok(path)
}

// --------------------------------------------------------------------------- status

fn status(args: &Args, env: &BTreeMap<String, String>, runner: Runner<'_>) -> Outcome {
    if let Err(outcome) = host_of(args) {
        return outcome;
    }
    let sha = args.sha.clone().or_else(|| env.get("SHA").cloned());
    let context = args
        .context
        .clone()
        .or_else(|| env.get("STATUS_CONTEXT").cloned());
    let (Some(sha), Some(wanted)) = (sha, context) else {
        return Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!("crafty release: {STATUS_USAGE}"),
        };
    };
    let repo = match repo_of(args, env) {
        Ok(repo) => repo,
        Err(outcome) => return outcome,
    };
    let wanted = wanted.trim().to_string();
    let base = format!("/repos/{repo}/commits/{sha}/statuses");
    let mut statuses: Vec<Value> = Vec::new();
    for page in 1..=20 {
        let path = format!("{base}?limit=50&page={page}");
        let (code, stdout, stderr) = match tea_api(runner, &path) {
            Ok(result) => result,
            Err(message) => return Outcome::fail(message),
        };
        if let Some(message) = http_status_error(&stdout, &stderr) {
            return Outcome::fail(format!("cannot read the statuses for {sha}: {message}"));
        }
        if code != 0 {
            return Outcome::fail(format!(
                "cannot read the statuses for {sha}: {}",
                last_line(&stdout, &stderr)
            ));
        }
        let value = match parse_json(&stdout, &format!("the status list for {sha}")) {
            Ok(value) => value,
            Err(message) => return Outcome::fail(message),
        };
        let batch = match value {
            Value::Array(batch) => batch,
            other => {
                return Outcome::fail(format!(
                    "unexpected status list for {sha}: {}",
                    py_repr(&other)
                ));
            }
        };
        let short = batch.len() < 50;
        statuses.extend(batch);
        if short {
            break;
        }
        if page == 20 {
            return Outcome::fail(format!(
                "more than 1000 statuses on {sha}: check the instance's status log"
            ));
        }
    }
    let candidates: Vec<&Value> = statuses
        .iter()
        .filter(|status| {
            status
                .get("context")
                .map(py_str)
                .map(|value| value == wanted)
                .unwrap_or(false)
        })
        .collect();
    if candidates.is_empty() {
        let mut contexts: Vec<String> = statuses
            .iter()
            .map(|status| {
                status
                    .get("context")
                    .filter(|value| py_truthy(value))
                    .map(py_str)
                    .unwrap_or_else(|| "?".to_string())
            })
            .collect();
        contexts.sort();
        contexts.dedup();
        let present = if contexts.is_empty() {
            "(none)".to_string()
        } else {
            py_repr(&Value::Array(
                contexts
                    .iter()
                    .map(|value| Value::String(value.clone()))
                    .collect(),
            ))
        };
        return Outcome::fail(format!(
            "no '{wanted}' status on {sha}: run CI on that commit, or pass the context the aggregate job reports. Contexts present: {present}"
        ));
    }
    let mut latest = candidates[0];
    let mut latest_id = status_id(latest);
    for candidate in &candidates[1..] {
        let id = status_id(candidate);
        if id > latest_id {
            latest = candidate;
            latest_id = id;
        }
    }
    let state = latest.get("status").cloned().unwrap_or(Value::Null);
    if !matches!(&state, Value::String(text) if text == "success") {
        return Outcome::fail(format!(
            "the latest '{wanted}' status on {sha} is {}, not success",
            py_repr(&state)
        ));
    }
    Outcome::ok(format!(
        "'{wanted}' passed on {sha}.\nA human verifies every artifact and checksum, then publishes the draft release.\n"
    ))
}

fn status_id(status: &Value) -> i64 {
    status.get("id").and_then(Value::as_i64).unwrap_or(0)
}

// --------------------------------------------------------------------------- unit tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encoding_matches_quote_safe_empty() {
        assert_eq!(percent_encode("v1.2.3"), "v1.2.3");
        assert_eq!(percent_encode("release/1 x"), "release%2F1%20x");
    }

    #[test]
    fn notes_render_version_and_fallback() {
        let directory =
            std::env::temp_dir().join(format!("crafty-release-unit-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("temp");
        let notes = directory.join("notes.md");
        std::fs::write(&notes, "Release {{VERSION}}\n").expect("notes");
        assert_eq!(render_notes(&notes, "v9"), "Release v9\n");
        assert_eq!(
            render_notes(&directory.join("missing.md"), "v9"),
            "Release v9\n"
        );
    }

    #[test]
    fn http_404_on_the_tag_endpoint_is_absent_not_a_release() {
        // tea exits 0 on an HTTP error and writes the `--include` status line to stderr, after a
        // `NOTE:` line. The 404 must mean "no release", never "the body is an existing release".
        let stderr = "NOTE: no gitea login detected, using the default login\n\
                      HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\n\r\n"
            .to_string();
        let runner = |command: &[String]| -> Result<(i32, String, String), String> {
            assert_eq!(command[0], "tea");
            assert_eq!(command[1], "api");
            assert_eq!(command[2], "--include");
            Ok((
                0,
                "{\"message\":\"Not Found\"}\n".to_string(),
                stderr.clone(),
            ))
        };
        assert_eq!(
            release_by_tag(&runner, "owner/repo", "v1").expect("404 is absent"),
            None
        );
        let parsed = Args {
            mode: Some(Mode::Check),
            tag: Some("v1".to_string()),
            repo: Some("owner/repo".to_string()),
            json: true,
            ..Args::default()
        };
        let outcome = check(&parsed, &BTreeMap::new(), &runner);
        assert_eq!(outcome.exit, EXIT_OK);
        assert_eq!(outcome.stdout, "{\"state\":\"absent\"}\n");
    }

    #[test]
    fn draft_release_carries_its_id() {
        let stderr = "NOTE: no gitea login detected\nHTTP/1.1 200 OK\r\n\r\n".to_string();
        let runner = |_command: &[String]| -> Result<(i32, String, String), String> {
            Ok((
                0,
                "{\"id\": 5, \"draft\": true, \"tag_name\": \"v1\"}\n".to_string(),
                stderr.clone(),
            ))
        };
        let release = release_by_tag(&runner, "owner/repo", "v1")
            .expect("read succeeds")
            .expect("release exists");
        assert_eq!(release_id(&release), Some("5".to_string()));
        let parsed = Args {
            mode: Some(Mode::Check),
            tag: Some("v1".to_string()),
            repo: Some("owner/repo".to_string()),
            json: true,
            ..Args::default()
        };
        let outcome = check(&parsed, &BTreeMap::new(), &runner);
        assert_eq!(outcome.exit, EXIT_OK);
        assert_eq!(outcome.stdout, "{\"id\":\"5\",\"state\":\"draft\"}\n");
    }

    #[test]
    fn http_403_on_the_tag_endpoint_is_an_error() {
        let stderr = "NOTE: no gitea login detected\nHTTP/1.1 403 Forbidden\r\n\r\n".to_string();
        let runner = |_command: &[String]| -> Result<(i32, String, String), String> {
            Ok((
                0,
                "{\"message\":\"user does not have permission\"}\n".to_string(),
                stderr.clone(),
            ))
        };
        let error = release_by_tag(&runner, "owner/repo", "v1").expect_err("403 is an error");
        assert!(error.contains("API 403:"), "{error}");
        assert!(error.contains("does not have permission"), "{error}");
        assert!(!error.contains("already exists"), "{error}");
    }

    #[test]
    fn status_verification_matches_the_inline_verifier() {
        let sha = "a".repeat(40);
        // A two-page status list: newest success is on page 2.
        let first: Vec<Value> = (1..=50)
            .map(|id| serde_json::json!({"id": id, "context": "other", "status": "success"}))
            .collect();
        let second =
            serde_json::json!([{"id": 60, "context": "ci / ci (push)", "status": "success"}]);
        let runner = |command: &[String]| -> Result<(i32, String, String), String> {
            let path = &command[3];
            if path.contains("page=1") {
                Ok((0, serde_json::to_string(&first).unwrap(), String::new()))
            } else {
                Ok((0, serde_json::to_string(&second).unwrap(), String::new()))
            }
        };
        let parsed = Args {
            mode: Some(Mode::Status),
            sha: Some(sha.clone()),
            context: Some("ci / ci (push)".to_string()),
            repo: Some("owner/repo".to_string()),
            ..Args::default()
        };
        let outcome = status(&parsed, &BTreeMap::new(), &runner);
        assert_eq!(outcome.exit, EXIT_OK);
        assert!(outcome
            .stdout
            .contains(&format!("'{0}' passed on {1}.", "ci / ci (push)", sha)));
        // The failing context is reported with the old wording.
        let failed = |command: &[String]| -> Result<(i32, String, String), String> {
            let _ = command;
            Ok((
                0,
                serde_json::to_string(&serde_json::json!([{"id": 1, "context": "ci / ci (push)", "status": "failure"}])).unwrap(),
                String::new(),
            ))
        };
        let outcome = status(&parsed, &BTreeMap::new(), &failed);
        assert_eq!(outcome.exit, EXIT_FAIL);
        assert_eq!(
            outcome.stderr,
            format!("the latest 'ci / ci (push)' status on {sha} is 'failure', not success\n")
        );
    }
}
