//! `repo-context`, `gitea-env`, `tea-setup` — the shell-eval-safe Gitea session context.
//!
//! These three commands replace the bash snippets a Gitea agent session used before 3.0 (Phase F3
//! deleted them with the skill's scripts): `templates/skills/gitea/lib/repository-context.sh` (infer
//! server/owner/repo from the git remote), `templates/skills/gitea/scripts/prepare-tea.sh` (infer the
//! context, register the `tea` login from `GITEA_TOKEN`, print the exports) and
//! `templates/collab/gitea/scripts/setup-tea.sh` (the Actions fallback from
//! `GITHUB_SERVER_URL`/`GITHUB_REPOSITORY`, then `eval prepare-tea.sh`).
//!
//! Every command prints only `export VAR=<quoted>` lines and is safe to `eval`; the quoting is bash
//! `printf '%q'` reproduced by [`crate::shell::bash_quote`], so an agent session sees the same bytes
//! the bash baselines printed. Tokens are never printed and never reach an argv:
//! `tea logins add` receives `GITEA_TOKEN` through the `GITEA_SERVER_TOKEN` environment variable,
//! exactly like `prepare-tea.sh`.
//!
//! | command | baseline | output |
//! |---|---|---|
//! | `repo-context` | `repository-context.sh` | `export REPOSITORY_CONTEXT_{SERVER,OWNER,REPO}` |
//! | `gitea-env` | `setup-tea.sh` derivation + `prepare-tea.sh` validation | the five `GITEA_*` exports, no `tea` calls |
//! | `tea-setup` | `prepare-tea.sh` (plus the `setup-tea.sh` env fallback) | the five `GITEA_*` exports after registration |
//!
//! ## Context resolution (one implementation, three entry points)
//!
//! 1. Environment first, with the `setup-tea.sh` fallbacks: `GITEA_SERVER`/`GITEA_OWNER`/
//!    `GITEA_REPO`, else `GITHUB_SERVER_URL`/`GITHUB_REPOSITORY_OWNER`/`GITHUB_REPOSITORY`
//!    (`owner/repo` splits into owner + repo; a bare repository name keeps the owner fallback).
//! 2. Whatever is still empty is inferred from `git remote get-url <remote>` with the
//!    `repository-context.sh` URL forms: `https://host/path`, `ssh://[user@]host/path` and
//!    `user@host:path`; `https`/`ssh` remotes become `https://host`, scp-style ones `https://host`;
//!    the last two path segments are owner and repo, and a `.git` suffix is stripped from repo.
//! 3. The `prepare-tea.sh` validations run (`GITEA_SERVER must start with http:// or https://`,
//!    `GITEA_OWNER is empty`, `GITEA_REPO is empty`), then `GITEA_LOGIN` defaults to
//!    `gitea-<host with every non-[A-Za-z0-9_.-] character replaced by ->`.
//!
//! ## Known divergences from the bash baselines (documented, not silent)
//!
//! - **No `tea` download.** `setup-tea.sh` downloads a pinned `tea` release when the binary is
//!   missing. The Rust port never downloads: the 3.0 runner-image contract guarantees `tea`, and a
//!   framework tool must not bootstrap binaries from the network. A missing `tea` is the
//!   `prepare-tea.sh` error (`tea is not installed`, exit 1), not an install attempt.
//! - **`gitea-env` is one command for two scripts.** `setup-tea.sh` requires all three variables
//!   from the Actions environment before `prepare-tea.sh` may infer from git; `gitea-env` combines
//!   both orders (env first, git remote for the rest) because a local agent session has no
//!   `GITHUB_*` variables. When the environment is complete the output is byte-identical to
//!   `setup-tea.sh` + `prepare-tea.sh`; when it is incomplete `setup-tea.sh` would exit 1 while
//!   `gitea-env` may succeed from the remote.
//! - `repo-context` keeps the baseline's `repository-context:` error prefix. `gitea-env` and
//!   `tea-setup` use `gitea-env:`/`prepare-tea:` because the former has no baseline script and the
//!   latter is the `prepare-tea.sh` contract; success output (stdout) is byte-identical.
//! - `--root`/`--remote` flags have no bash counterpart (the scripts assume the repository root and
//!   `origin`); they exist so the command can run from anywhere and so tests need no `cd`.
//! - A failing `tea logins add` exits with `tea`'s status, like the `set -euo pipefail` baseline;
//!   its stderr is forwarded, its stdout discarded (`>/dev/null` in the baseline).

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::cli::{emit, usage, usage_exit, Env, Outcome};
use crate::host;
use crate::shell::bash_quote;

const REPO_CONTEXT_USAGE: &str = "\
usage: crafty repo-context [--remote NAME] [--remote-url URL] [--root DIR]

Print the repository context inferred from the git remote (the repository-context.sh contract):
  export REPOSITORY_CONTEXT_SERVER=...
  export REPOSITORY_CONTEXT_OWNER=...
  export REPOSITORY_CONTEXT_REPO=...
";

const GITEA_ENV_USAGE: &str = "\
usage: crafty gitea-env [--root DIR] [--remote NAME]

Print the Gitea session environment (shell-eval safe, no tea calls):
  export GITEA_SERVER=... GITEA_OWNER=... GITEA_REPO=... GITEA_REPO_SLUG=... GITEA_LOGIN=...
";

const TEA_SETUP_USAGE: &str = "\
usage: crafty tea-setup [--root DIR] [--remote NAME]

Register/reuse the tea login for the repository's Gitea server, then print the session environment:
  export GITEA_SERVER=... GITEA_OWNER=... GITEA_REPO=... GITEA_REPO_SLUG=... GITEA_LOGIN=...
GITEA_TOKEN registers the login (passed to tea via GITEA_SERVER_TOKEN, never on a command line);
without it a stored login for the derived name must exist.
";

/// One inferred repository context (`REPOSITORY_CONTEXT_{SERVER,OWNER,REPO}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RepoContext {
    pub server: String,
    pub owner: String,
    pub repo: String,
}

pub fn command_repo_context(arguments: &[String]) -> i32 {
    match run_repo_context(arguments) {
        Ok(outcome) => emit(&outcome),
        Err(message) => usage_exit(&message),
    }
}

pub fn command_gitea_env(arguments: &[String]) -> i32 {
    match run_gitea_env(arguments) {
        Ok(outcome) => emit(&outcome),
        Err(message) => usage_exit(&message),
    }
}

pub fn command_tea_setup(arguments: &[String]) -> i32 {
    match run_tea_setup(arguments) {
        Ok(outcome) => emit(&outcome),
        Err(message) => usage_exit(&message),
    }
}

#[derive(Debug, Default)]
struct SessionOptions {
    root: Option<PathBuf>,
    remote: Option<String>,
    remote_url: Option<String>,
    help: bool,
}

fn parse_session_options(arguments: &[String]) -> Result<SessionOptions, String> {
    let mut options = SessionOptions::default();
    let mut iter = arguments.iter();
    while let Some(argument) = iter.next() {
        match argument.as_str() {
            "-h" | "--help" => options.help = true,
            "--root" => {
                let value = iter
                    .next()
                    .ok_or_else(|| usage("--root needs a directory"))?;
                options.root = Some(PathBuf::from(value));
            }
            "--remote" => {
                let value = iter.next().ok_or_else(|| usage("--remote needs a name"))?;
                options.remote = Some(value.clone());
            }
            "--remote-url" => {
                let value = iter
                    .next()
                    .ok_or_else(|| usage("--remote-url needs a URL"))?;
                options.remote_url = Some(value.clone());
            }
            other if other.starts_with("--root=") => {
                options.root = Some(PathBuf::from(&other["--root=".len()..]));
            }
            other if other.starts_with("--remote=") => {
                options.remote = Some(other["--remote=".len()..].to_string());
            }
            other if other.starts_with("--remote-url=") => {
                options.remote_url = Some(other["--remote-url=".len()..].to_string());
            }
            other if other.starts_with('-') => {
                return Err(usage(&format!("unknown flag: {other}")));
            }
            other => return Err(usage(&format!("unexpected argument: {other}"))),
        }
    }
    Ok(options)
}

fn print_help(usage_text: &str) -> Outcome {
    Outcome::ok(usage_text.to_string())
}

fn work_root(options: &SessionOptions) -> PathBuf {
    options.root.clone().unwrap_or_else(|| PathBuf::from("."))
}

fn remote_name(options: &SessionOptions) -> String {
    options
        .remote
        .clone()
        .unwrap_or_else(|| "origin".to_string())
}

// --------------------------------------------------------------------------- repository context

/// Bash `IFS='/' read -r -a parts <<<"$path"`: an empty input has no fields, one trailing
/// separator terminates the last field, and interior/leading empty fields are kept.
pub(crate) fn bash_path_split(path: &str) -> Vec<String> {
    if path.is_empty() {
        return Vec::new();
    }
    let mut parts: Vec<String> = path.split('/').map(str::to_string).collect();
    if parts.len() > 1 && parts.last().is_some_and(String::is_empty) {
        parts.pop();
    }
    parts
}

/// `repository_context_infer_from_remote_url`: the three URL forms and the two blocking errors.
pub(crate) fn infer_from_remote_url(remote_url: &str) -> Result<RepoContext, String> {
    let (server, path) = split_remote_url(remote_url)
        .ok_or_else(|| format!("unsupported git remote URL: {remote_url}"))?;
    let parts = bash_path_split(&path);
    if parts.len() < 2 {
        return Err(format!(
            "cannot infer owner/repo from git remote URL: {remote_url}"
        ));
    }
    let owner = parts[parts.len() - 2].clone();
    let last = &parts[parts.len() - 1];
    let repo = last.strip_suffix(".git").unwrap_or(last).to_string();
    Ok(RepoContext {
        server,
        owner,
        repo,
    })
}

/// The `repository-context.sh` regexes, in order: `https?://host/path`, `ssh://[user@]host/path`,
/// `user@host:path`. Returns `(server, path)`.
fn split_remote_url(remote_url: &str) -> Option<(String, String)> {
    for scheme in ["http://", "https://"] {
        if let Some(rest) = remote_url.strip_prefix(scheme) {
            let slash = rest.find('/')?;
            let host = &rest[..slash];
            let path = &rest[slash + 1..];
            if host.is_empty() || path.is_empty() {
                return None;
            }
            return Some((
                format!("{}://{}", &scheme[..scheme.len() - 3], host),
                path.to_string(),
            ));
        }
    }
    if let Some(rest) = remote_url.strip_prefix("ssh://") {
        let slash = rest.find('/')?;
        let authority = &rest[..slash];
        let path = &rest[slash + 1..];
        if path.is_empty() {
            return None;
        }
        let host = match authority.split_once('@') {
            Some((user, host)) => {
                if user.is_empty() || host.is_empty() {
                    // `([^@/]+@)?` may be omitted, so a leading `@` makes the whole match fail.
                    return None;
                }
                host
            }
            None => authority,
        };
        if host.is_empty() {
            return None;
        }
        return Some((format!("https://{host}"), path.to_string()));
    }
    // scp-style: user@host:path (`^[^@]+@([^:]+):(.+)$`).
    let at = remote_url.find('@')?;
    if at == 0 {
        return None;
    }
    let after = &remote_url[at + 1..];
    let colon = after.find(':')?;
    let host = &after[..colon];
    let path = &after[colon + 1..];
    if host.is_empty() || path.is_empty() {
        return None;
    }
    Some((format!("https://{host}"), path.to_string()))
}

/// `repository_context_infer_from_git_remote`: run `git remote get-url` in `root`.
pub(crate) fn read_git_remote(root: &Path, remote_name: &str) -> Result<String, String> {
    let output = Command::new("git")
        .arg("remote")
        .arg("get-url")
        .arg(remote_name)
        .current_dir(root)
        .output();
    match output {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            // Bash `$(...)` removes trailing newlines, nothing else.
            Ok(stdout.trim_end_matches('\n').to_string())
        }
        _ => Err(format!("failed to read git remote '{remote_name}'")),
    }
}

fn context_outcome(context: &RepoContext) -> Outcome {
    Outcome::ok(format!(
        "export REPOSITORY_CONTEXT_SERVER={}\nexport REPOSITORY_CONTEXT_OWNER={}\nexport REPOSITORY_CONTEXT_REPO={}\n",
        bash_quote(&context.server),
        bash_quote(&context.owner),
        bash_quote(&context.repo)
    ))
}

fn run_repo_context(arguments: &[String]) -> Result<Outcome, String> {
    let options = parse_session_options(arguments)?;
    if options.help {
        return Ok(print_help(REPO_CONTEXT_USAGE));
    }
    let remote_url = match &options.remote_url {
        Some(url) => url.clone(),
        None => match read_git_remote(&work_root(&options), &remote_name(&options)) {
            Ok(url) => url,
            Err(message) => return Ok(Outcome::fail(&format!("repository-context: {message}"))),
        },
    };
    match infer_from_remote_url(&remote_url) {
        Ok(context) => Ok(context_outcome(&context)),
        Err(message) => Ok(Outcome::fail(&format!("repository-context: {message}"))),
    }
}

// --------------------------------------------------------------------------- environment context

fn env_or(env: &Env, name: &str, fallback: impl FnOnce() -> String) -> String {
    match env.get(name) {
        Some(value) if !value.is_empty() => value.clone(),
        _ => fallback(),
    }
}

fn raw_env(env: &Env, name: &str) -> String {
    env.get(name).cloned().unwrap_or_default()
}

/// The `setup-tea.sh` derivation (Actions environment, `GITEA_*` first, `@GITHUB_*` fallbacks).
fn derive_actions_env(env: &Env) -> RepoContext {
    let server = env_or(env, "GITEA_SERVER", || raw_env(env, "GITHUB_SERVER_URL"));
    let repo_full = env_or(env, "GITEA_REPO", || raw_env(env, "GITHUB_REPOSITORY"));
    let mut owner = raw_env(env, "GITEA_OWNER");
    let mut repo = String::new();
    if !repo_full.is_empty() {
        match repo_full.find('/') {
            Some(first_slash) => {
                if owner.is_empty() {
                    // `${repo_full%%/*}`: everything before the first slash.
                    owner = repo_full[..first_slash].to_string();
                }
                // `${repo_full##*/}`: everything after the last slash.
                repo = match repo_full.rfind('/') {
                    Some(last_slash) => repo_full[last_slash + 1..].to_string(),
                    None => repo_full.clone(),
                };
            }
            None => {
                repo = env_or(env, "GITEA_REPO", || repo_full.clone());
            }
        }
    }
    if owner.is_empty() {
        owner = raw_env(env, "GITHUB_REPOSITORY_OWNER");
    }
    RepoContext {
        server,
        owner,
        repo,
    }
}

/// Resolve the context: environment first, then the git remote for whatever is still missing.
fn resolve_context(
    env: &Env,
    root: &Path,
    remote_name: &str,
    program: &str,
) -> Result<RepoContext, String> {
    let mut context = derive_actions_env(env);
    if context.server.is_empty() || context.owner.is_empty() || context.repo.is_empty() {
        let remote_url = read_git_remote(root, remote_name)
            .map_err(|message| format!("{program}: {message}"))?;
        let inferred = infer_from_remote_url(&remote_url)
            .map_err(|message| format!("{program}: {message}"))?;
        if context.server.is_empty() {
            context.server = inferred.server;
        }
        if context.owner.is_empty() {
            context.owner = inferred.owner;
        }
        if context.repo.is_empty() {
            context.repo = inferred.repo;
        }
    }
    Ok(context)
}

fn validate_context(context: &RepoContext, program: &str) -> Result<(), String> {
    if !(context.server.starts_with("http://") || context.server.starts_with("https://")) {
        return Err(format!(
            "{program}: GITEA_SERVER must start with http:// or https://"
        ));
    }
    if context.owner.is_empty() {
        return Err(format!("{program}: GITEA_OWNER is empty"));
    }
    if context.repo.is_empty() {
        return Err(format!("{program}: GITEA_REPO is empty"));
    }
    Ok(())
}

fn host_of(server: &str) -> String {
    let without_scheme = server
        .strip_prefix("http://")
        .or_else(|| server.strip_prefix("https://"))
        .unwrap_or(server);
    without_scheme
        .split('/')
        .next()
        .unwrap_or_default()
        .to_string()
}

/// `gitea-${host//[^A-Za-z0-9_.-]/-}` unless `GITEA_LOGIN` overrides it.
fn login_of(env: &Env, server: &str) -> String {
    let explicit = raw_env(env, "GITEA_LOGIN");
    if !explicit.is_empty() {
        return explicit;
    }
    let sanitized: String = host_of(server)
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '-') {
                character
            } else {
                '-'
            }
        })
        .collect();
    format!("gitea-{sanitized}")
}

fn exports_outcome(context: &RepoContext, login: &str) -> Outcome {
    Outcome::ok(format!(
        "export GITEA_SERVER={}\nexport GITEA_OWNER={}\nexport GITEA_REPO={}\nexport GITEA_REPO_SLUG={}\nexport GITEA_LOGIN={}\n",
        bash_quote(&context.server),
        bash_quote(&context.owner),
        bash_quote(&context.repo),
        bash_quote(&format!("{}/{}", context.owner, context.repo)),
        bash_quote(login)
    ))
}

fn run_gitea_env(arguments: &[String]) -> Result<Outcome, String> {
    let options = parse_session_options(arguments)?;
    if options.help {
        return Ok(print_help(GITEA_ENV_USAGE));
    }
    let env = crate::cli::process_env();
    let context = match resolve_context(
        &env,
        &work_root(&options),
        &remote_name(&options),
        "gitea-env",
    ) {
        Ok(context) => context,
        Err(message) => return Ok(Outcome::fail(&message)),
    };
    if let Err(message) = validate_context(&context, "gitea-env") {
        return Ok(Outcome::fail(&message));
    }
    let login = login_of(&env, &context.server);
    Ok(exports_outcome(&context, &login))
}

// --------------------------------------------------------------------------- tea setup

fn tea_installed() -> bool {
    host::which("tea").is_some()
}

fn run_quiet(command: &[String]) -> Option<i32> {
    host::run_command(command).ok().map(|output| output.code)
}

fn run_tea_setup(arguments: &[String]) -> Result<Outcome, String> {
    let options = parse_session_options(arguments)?;
    if options.help {
        return Ok(print_help(TEA_SETUP_USAGE));
    }
    if !tea_installed() {
        return Ok(Outcome::fail("prepare-tea: tea is not installed"));
    }
    let env = crate::cli::process_env();
    let context = match resolve_context(
        &env,
        &work_root(&options),
        &remote_name(&options),
        "prepare-tea",
    ) {
        Ok(context) => context,
        Err(message) => return Ok(Outcome::fail(&message)),
    };
    if let Err(message) = validate_context(&context, "prepare-tea") {
        return Ok(Outcome::fail(&message));
    }
    let login = login_of(&env, &context.server);
    let token = raw_env(&env, "GITEA_TOKEN");
    if !token.is_empty() {
        // Replace any stale entry, then register with the token only in the environment.
        let _ = run_quiet(&[
            "tea".to_string(),
            "logins".to_string(),
            "delete".to_string(),
            login.clone(),
        ]);
        let add = vec![
            "tea".to_string(),
            "logins".to_string(),
            "add".to_string(),
            "--name".to_string(),
            login.clone(),
            "--url".to_string(),
            context.server.clone(),
            "--no-version-check".to_string(),
        ];
        let add_environment = vec![("GITEA_SERVER_TOKEN".to_string(), token)];
        match host::run_command_with_env(&add, &add_environment) {
            Ok(output) if output.code == 0 => {}
            Ok(output) => {
                // `set -e`: the baseline exits with tea's status and its stderr was already shown.
                return Ok(Outcome {
                    exit: output.code,
                    stdout: String::new(),
                    stderr: output.stderr,
                });
            }
            Err(_) => {
                return Ok(Outcome::fail("prepare-tea: tea is not installed"));
            }
        }
    }
    let default = vec![
        "tea".to_string(),
        "logins".to_string(),
        "default".to_string(),
        login.clone(),
    ];
    let default_ok = run_quiet(&default).is_some_and(|code| code == 0);
    if !default_ok {
        return Ok(Outcome::fail(&format!(
            "prepare-tea: GITEA_TOKEN is required (no stored tea login '{login}' for {})",
            context.server
        )));
    }
    Ok(exports_outcome(&context, &login))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(server: &str, owner: &str, repo: &str) -> RepoContext {
        RepoContext {
            server: server.to_string(),
            owner: owner.to_string(),
            repo: repo.to_string(),
        }
    }

    #[test]
    fn bash_path_split_matches_read_ra() {
        assert_eq!(bash_path_split("acme/demo"), vec!["acme", "demo"]);
        assert_eq!(bash_path_split("acme/demo/"), vec!["acme", "demo"]);
        assert_eq!(bash_path_split("/acme/demo"), vec!["", "acme", "demo"]);
        assert_eq!(bash_path_split("a//b"), vec!["a", "", "b"]);
        assert_eq!(bash_path_split("a//"), vec!["a", ""]);
        assert_eq!(bash_path_split("/"), vec![""]);
        assert_eq!(bash_path_split("//"), vec!["", ""]);
        assert_eq!(bash_path_split(""), Vec::<String>::new());
    }

    #[test]
    fn https_remote_inference_matches_repository_context_sh() {
        assert_eq!(
            infer_from_remote_url("https://gitea.example.invalid/acme/demo.git").unwrap(),
            context("https://gitea.example.invalid", "acme", "demo")
        );
        assert_eq!(
            infer_from_remote_url("http://gitea.example.invalid/acme/demo").unwrap(),
            context("http://gitea.example.invalid", "acme", "demo")
        );
        // Trailing slash: read -ra keeps both segments.
        assert_eq!(
            infer_from_remote_url("https://gitea.example.invalid/acme/demo/").unwrap(),
            context("https://gitea.example.invalid", "acme", "demo")
        );
        // Path prefix: the last two segments win.
        assert_eq!(
            infer_from_remote_url("https://host/git/acme/demo").unwrap(),
            context("https://host", "acme", "demo")
        );
    }

    #[test]
    fn ssh_and_scp_remotes_become_https() {
        assert_eq!(
            infer_from_remote_url("ssh://git@gitea.example.invalid:2222/acme/demo.git").unwrap(),
            context("https://gitea.example.invalid:2222", "acme", "demo")
        );
        assert_eq!(
            infer_from_remote_url("git@gitea.example.invalid:acme/demo.git").unwrap(),
            context("https://gitea.example.invalid", "acme", "demo")
        );
    }

    #[test]
    fn unsupported_remotes_match_the_baseline_messages() {
        assert_eq!(
            infer_from_remote_url("file:///tmp/repo").unwrap_err(),
            "unsupported git remote URL: file:///tmp/repo"
        );
        assert_eq!(
            infer_from_remote_url("https://host").unwrap_err(),
            "unsupported git remote URL: https://host"
        );
        assert_eq!(
            infer_from_remote_url("https://host/owner").unwrap_err(),
            "cannot infer owner/repo from git remote URL: https://host/owner"
        );
    }

    #[test]
    fn actions_env_derivation_matches_setup_tea() {
        let mut env = Env::new();
        env.insert(
            "GITHUB_SERVER_URL".to_string(),
            "https://gitea.example.invalid".to_string(),
        );
        env.insert("GITHUB_REPOSITORY".to_string(), "acme/demo".to_string());
        env.insert("GITHUB_REPOSITORY_OWNER".to_string(), "acme".to_string());
        assert_eq!(
            derive_actions_env(&env),
            context("https://gitea.example.invalid", "acme", "demo")
        );

        let mut bare = Env::new();
        bare.insert("GITHUB_REPOSITORY".to_string(), "demo".to_string());
        bare.insert("GITHUB_REPOSITORY_OWNER".to_string(), "acme".to_string());
        let derived = derive_actions_env(&bare);
        assert_eq!(derived.owner, "acme");
        assert_eq!(derived.repo, "demo");

        let mut nested = Env::new();
        nested.insert("GITEA_SERVER".to_string(), "https://host".to_string());
        nested.insert("GITEA_REPO".to_string(), "group/acme/demo".to_string());
        let derived = derive_actions_env(&nested);
        assert_eq!(derived.owner, "group");
        assert_eq!(derived.repo, "demo");
    }

    #[test]
    fn login_derivation_matches_prepare_tea() {
        let env = Env::new();
        assert_eq!(
            login_of(&env, "https://gitea.example.invalid"),
            "gitea-gitea.example.invalid"
        );
        assert_eq!(
            login_of(&env, "http://127.0.0.1:8000"),
            "gitea-127.0.0.1-8000"
        );
        let mut explicit = Env::new();
        explicit.insert("GITEA_LOGIN".to_string(), "mine".to_string());
        assert_eq!(login_of(&explicit, "https://host"), "mine");
    }

    #[test]
    fn exports_are_shell_eval_safe() {
        let outcome = exports_outcome(
            &context("https://gitea.example.invalid", "acme", "demo"),
            "gitea-gitea.example.invalid",
        );
        assert_eq!(
            outcome.stdout,
            "export GITEA_SERVER=https://gitea.example.invalid\n\
             export GITEA_OWNER=acme\n\
             export GITEA_REPO=demo\n\
             export GITEA_REPO_SLUG=acme/demo\n\
             export GITEA_LOGIN=gitea-gitea.example.invalid\n"
        );
        assert!(outcome.stderr.is_empty());
    }

    #[test]
    fn validation_matches_prepare_tea() {
        let mut bad = context("ftp://host", "acme", "demo");
        assert_eq!(
            validate_context(&bad, "prepare-tea").unwrap_err(),
            "prepare-tea: GITEA_SERVER must start with http:// or https://"
        );
        bad.server = "https://host".to_string();
        assert!(validate_context(&bad, "prepare-tea").is_ok());
        let mut empty_owner = context("https://host", "", "demo");
        assert_eq!(
            validate_context(&empty_owner, "prepare-tea").unwrap_err(),
            "prepare-tea: GITEA_OWNER is empty"
        );
        empty_owner.owner = "acme".to_string();
        empty_owner.repo = String::new();
        assert_eq!(
            validate_context(&empty_owner, "prepare-tea").unwrap_err(),
            "prepare-tea: GITEA_REPO is empty"
        );
    }

    #[test]
    fn parse_options_rejects_unknown_flags() {
        assert!(parse_session_options(&["--bogus".to_string()]).is_err());
        assert!(parse_session_options(&["extra".to_string()]).is_err());
        assert!(parse_session_options(&["--root".to_string()]).is_err());
        let options = parse_session_options(&["--root=d".to_string(), "--remote=r".to_string()])
            .expect("parses");
        assert_eq!(options.root, Some(PathBuf::from("d")));
        assert_eq!(options.remote.as_deref(), Some("r"));
    }
}
