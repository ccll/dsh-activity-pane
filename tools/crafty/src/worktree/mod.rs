//! `crafty worktree` — checkout isolation for authoring work.
//!
//! crafty's write model: the **primary checkout** (the repository's main working tree) stays on the
//! default branch and is read-only; every authoring change happens in a linked worktree created for
//! the task, so a second session switching, resetting or cleaning the primary checkout cannot
//! destroy it. The command is the machine part of that rule:
//!
//! - `check [--hook]`: the guard. In the primary checkout a commit is refused (`--hook`, used by the
//!   generated pre-commit hook); a plain run also fails when the primary checkout sits on a
//!   non-default branch (the unsafe state), and passes in a linked worktree, on a default-branch
//!   primary checkout, on a detached HEAD and outside a git repository.
//! - `open --slug SLUG [--branch BRANCH] [--base REF]`: create a sibling linked worktree
//!   (`<repo>-wt-<slug>`, or under `.crafty.json` `worktree.root`) from the latest default branch.
//! - `list [--json]`: linked worktrees with branch and dirty state — recovery and dispatch aid.
//! - `close [--force]`: remove the current linked worktree; a dirty worktree is refused unless
//!   `--force`.
//!
//! The guard is local-only: CI runner clones never install or run the hook, and the plain check
//! passes on a detached HEAD or a default-branch primary checkout. `.crafty.json` `worktree.enabled`
//! (default true) turns the guard off for a project that records the exception.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};

const MAIN_HELP: &str = "\
usage: crafty worktree <check|open|list|close> [options]

Checkout isolation: the primary checkout is read-only on the default branch; authoring work happens
in a linked worktree, so a second session cannot lose it by switching branches or restoring files.

  check [--root DIR] [--hook] [--json] [--quiet] [--allow-primary]
        The guard. `--hook` refuses any commit made in the primary checkout (the generated
        pre-commit hook calls it). A plain run fails only when the primary checkout is on a
        non-default branch. Passes in a linked worktree, a detached HEAD and outside git.
  open --slug SLUG [--branch BRANCH] [--base REF] [--root DIR] [--json]
        Create a sibling linked worktree `<repo>-wt-<slug>` (or under `worktree.root`) from
        `origin/<default>` (or the recorded default branch). Prints the path and the `cd` hint.
  list [--root DIR] [--json]
        Every linked worktree with its branch and dirty state.
  close [--force] [--root DIR]
        Remove the current linked worktree. Refuses a dirty worktree unless `--force`.
";

/// Parsed invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Check,
    Open,
    List,
    Close,
}

#[derive(Debug, Clone)]
struct Args {
    action: Action,
    root: String,
    hook: bool,
    json: bool,
    quiet: bool,
    allow_primary: bool,
    force: bool,
    slug: Option<String>,
    branch: Option<String>,
    base: Option<String>,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            action: Action::Check,
            root: ".".to_string(),
            hook: false,
            json: false,
            quiet: false,
            allow_primary: false,
            force: false,
            slug: None,
            branch: None,
            base: None,
        }
    }
}

#[derive(Debug)]
enum Parsed {
    Help(String),
    Run(Args),
}

/// Captured output of one invocation (same shape as the other commands).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub exit: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Outcome {
    fn ok(stdout: String) -> Self {
        Outcome {
            exit: EXIT_OK,
            stdout,
            stderr: String::new(),
        }
    }

    fn fail(stdout: String, stderr: String) -> Self {
        Outcome {
            exit: EXIT_FAIL,
            stdout,
            stderr,
        }
    }

    fn usage(message: String) -> Self {
        Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!("crafty worktree: {message}\n"),
        }
    }
}

/// Run the subcommand, print its output, and return the process exit code.
pub fn command(arguments: &[String]) -> i32 {
    let outcome = execute(arguments);
    print!("{}", outcome.stdout);
    eprint!("{}", outcome.stderr);
    outcome.exit
}

/// Run the subcommand without printing (unit-testable).
pub fn execute(arguments: &[String]) -> Outcome {
    match parse(arguments) {
        Err(message) => Outcome::usage(message),
        Ok(Parsed::Help(text)) => Outcome::ok(text),
        Ok(Parsed::Run(args)) => run(&args),
    }
}

fn parse(arguments: &[String]) -> Result<Parsed, String> {
    let mut args = Args::default();
    let mut position: Option<Action> = None;
    let mut index = 0;
    while index < arguments.len() {
        let token = arguments[index].as_str();
        index += 1;
        match token {
            "-h" | "--help" => return Ok(Parsed::Help(MAIN_HELP.to_string())),
            "--hook" => args.hook = true,
            "--json" => args.json = true,
            "--quiet" => args.quiet = true,
            "--allow-primary" => args.allow_primary = true,
            "--force" => args.force = true,
            "--root" | "--slug" | "--branch" | "--base" => {
                let Some(value) = arguments.get(index) else {
                    return Err(format!("{token} needs a value"));
                };
                index += 1;
                match token {
                    "--root" => args.root = value.clone(),
                    "--slug" => args.slug = Some(value.clone()),
                    "--branch" => args.branch = Some(value.clone()),
                    _ => args.base = Some(value.clone()),
                }
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown flag: {other} (see `crafty worktree --help`)"
                ));
            }
            "check" | "open" | "list" | "close" => {
                let action = match token {
                    "check" => Action::Check,
                    "open" => Action::Open,
                    "list" => Action::List,
                    _ => Action::Close,
                };
                if position.replace(action).is_some() {
                    return Err(format!("unexpected argument: {token}"));
                }
            }
            other => return Err(format!("unexpected argument: {other}")),
        }
    }
    args.action = position.unwrap_or(Action::Check);
    Ok(Parsed::Run(args))
}

fn abspath(value: &str) -> PathBuf {
    let path = Path::new(value);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|current| current.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

/// One `git worktree list --porcelain` entry.
#[derive(Debug, Clone)]
struct WorktreeEntry {
    path: PathBuf,
    branch: Option<String>,
}

/// The repository as seen from `root`: the primary checkout and every linked worktree.
#[derive(Debug, Clone)]
struct Repository {
    toplevel: PathBuf,
    primary: PathBuf,
    branch: Option<String>,
    entries: Vec<WorktreeEntry>,
}

impl Repository {
    fn is_primary(&self) -> bool {
        paths_equal(&self.toplevel, &self.primary)
    }
}

fn paths_equal(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

fn git(root: &Path, arguments: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(arguments)
        .current_dir(root)
        .output()
        .map_err(|error| format!("cannot run git {}: {error}", arguments.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            String::new()
        } else {
            format!(": {stderr}")
        };
        return Err(format!("git {} failed{detail}", arguments.join(" ")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn repository(root: &Path) -> Result<Repository, String> {
    let toplevel = git(root, &["rev-parse", "--show-toplevel"])
        .map_err(|_| "not a git repository".to_string())?;
    let toplevel = PathBuf::from(toplevel.trim());
    let listed = git(root, &["worktree", "list", "--porcelain"])?;
    let entries = parse_worktrees(&listed);
    let primary = entries
        .first()
        .map(|entry| entry.path.clone())
        .unwrap_or_else(|| toplevel.clone());
    let branch = git(root, &["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    Ok(Repository {
        toplevel,
        primary,
        branch,
        entries,
    })
}

/// Parse `git worktree list --porcelain`; the first entry is always the primary checkout.
fn parse_worktrees(text: &str) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    let flush = |entries: &mut Vec<WorktreeEntry>,
                 path: &mut Option<PathBuf>,
                 branch: &mut Option<String>| {
        if let Some(value) = path.take() {
            entries.push(WorktreeEntry {
                path: value,
                branch: branch.take(),
            });
        }
    };
    for line in text.lines() {
        if line.is_empty() {
            flush(&mut entries, &mut path, &mut branch);
            continue;
        }
        if let Some(value) = line.strip_prefix("worktree ") {
            flush(&mut entries, &mut path, &mut branch);
            path = Some(PathBuf::from(unquote(value)));
        } else if let Some(value) = line.strip_prefix("branch refs/heads/") {
            branch = Some(value.to_string());
        }
    }
    flush(&mut entries, &mut path, &mut branch);
    entries
}

/// Unquote git's C-style quoting for porcelain paths (`"a b\\c"`).
fn unquote(value: &str) -> String {
    let value = value.trim();
    if !(value.starts_with('"') && value.ends_with('"') && value.len() >= 2) {
        return value.to_string();
    }
    let inner = &value[1..value.len() - 1];
    let mut result = String::new();
    let mut characters = inner.chars();
    while let Some(character) = characters.next() {
        if character == '\\' {
            if let Some(escaped) = characters.next() {
                match escaped {
                    'n' => result.push('\n'),
                    't' => result.push('\t'),
                    other => result.push(other),
                }
            }
        } else {
            result.push(character);
        }
    }
    result
}

/// The project facts the guard and `open` need from `.crafty.json`.
#[derive(Debug, Clone)]
struct WorktreeConfig {
    enabled: bool,
    root: Option<String>,
    default_branch: String,
}

fn read_config(primary: &Path) -> WorktreeConfig {
    let mut config = WorktreeConfig {
        enabled: true,
        root: None,
        default_branch: "main".to_string(),
    };
    let Some(text) = std::fs::read_to_string(primary.join(".crafty.json")).ok() else {
        return config;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return config;
    };
    if let Some(worktree) = value.get("worktree") {
        if let Some(enabled) = worktree.get("enabled").and_then(serde_json::Value::as_bool) {
            config.enabled = enabled;
        }
        config.root = worktree
            .get("root")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
    }
    if let Some(branch) = value
        .get("hosting")
        .and_then(|hosting| hosting.get("default_branch"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        config.default_branch = branch.to_string();
    }
    config
}

fn run(args: &Args) -> Outcome {
    let root = abspath(&args.root);
    let repository = match repository(&root) {
        Ok(repository) => repository,
        Err(_) if args.action == Action::Check => {
            return pass(args, "not a git repository: the guard does not apply");
        }
        Err(message) => {
            return Outcome::fail(String::new(), format!("crafty worktree: {message}\n"))
        }
    };
    let config = read_config(&repository.primary);
    match args.action {
        Action::Check => check(args, &repository, &config),
        Action::Open => open(args, &repository, &config),
        Action::List => list(args, &repository),
        Action::Close => close(args, &repository),
    }
}

/// The guard's verdict; pure so tests do not depend on the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Pass(&'static str),
    PassPrimaryOnDefault,
    FailPrimary,
}

fn verdict(repository: &Repository, config: &WorktreeConfig, hook: bool) -> Verdict {
    if !repository.is_primary() {
        return Verdict::Pass("linked worktree: authoring is allowed here");
    }
    match repository.branch.as_deref() {
        None => Verdict::Pass("detached HEAD: the guard does not apply"),
        Some(branch) if branch == config.default_branch => {
            if hook {
                Verdict::FailPrimary
            } else {
                Verdict::PassPrimaryOnDefault
            }
        }
        Some(_) => Verdict::FailPrimary,
    }
}

fn check(args: &Args, repository: &Repository, config: &WorktreeConfig) -> Outcome {
    if !config.enabled {
        return pass(
            args,
            "worktree.enabled is false in .crafty.json: the guard is disabled",
        );
    }
    let allow_primary = args.allow_primary
        || std::env::var("CRAFTY_ALLOW_PRIMARY")
            .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
    match verdict(repository, config, args.hook) {
        Verdict::Pass(reason) => pass(args, reason),
        Verdict::PassPrimaryOnDefault => pass(
            args,
            "the primary checkout is on the default branch: keep it read-only",
        ),
        Verdict::FailPrimary if allow_primary => {
            let message = "warning: the primary checkout write is allowed only by an explicit override (--allow-primary/CRAFTY_ALLOW_PRIMARY)\n".to_string();
            Outcome::ok(if args.json {
                json_guard(repository, config, false, "allowed by override").to_string() + "\n"
            } else if args.quiet {
                String::new()
            } else {
                message
            })
        }
        Verdict::FailPrimary => {
            let branch = repository
                .branch
                .clone()
                .unwrap_or_else(|| "(detached)".to_string());
            let slug = "<slug>";
            let fix = format!(
                "cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- worktree open --slug {slug}"
            );
            let mut message = String::new();
            message.push_str(&format!(
                "error   checkout: the primary checkout ({}) must stay read-only on `{}`; authoring happens in a linked worktree\n",
                repository.toplevel.display(),
                config.default_branch
            ));
            message.push_str(&format!("        current branch: {branch}\n"));
            message.push_str(&format!("        fix: {fix}\n"));
            message.push_str(
                "        then `cd` into the printed path and commit there; another session switching the primary checkout cannot touch it\n",
            );
            message.push_str(
                "        override (recorded): pass `--allow-primary` or set CRAFTY_ALLOW_PRIMARY=1\n",
            );
            message.push_str("crafty_worktree: 1 error(s)\n");
            if args.json {
                Outcome::fail(
                    json_guard(repository, config, false, "primary checkout is read-only")
                        .to_string()
                        + "\n",
                    String::new(),
                )
            } else if args.quiet {
                Outcome::fail(String::new(), String::new())
            } else {
                Outcome::fail(String::new(), message)
            }
        }
    }
}

fn json_guard(
    repository: &Repository,
    config: &WorktreeConfig,
    ok: bool,
    reason: &str,
) -> serde_json::Value {
    serde_json::json!({
        "ok": ok,
        "checkout": repository.toplevel.display().to_string(),
        "primary": repository.is_primary(),
        "branch": repository.branch.clone(),
        "default_branch": config.default_branch.clone(),
        "reason": reason,
    })
}

fn pass(args: &Args, reason: &str) -> Outcome {
    if args.json {
        // The exact repository facts are added by the caller path; a plain pass prints the reason.
        return Outcome::ok(serde_json::json!({"ok": true, "reason": reason}).to_string() + "\n");
    }
    if args.quiet {
        return Outcome::ok(String::new());
    }
    Outcome::ok(format!("crafty_worktree: clean — {reason}\n"))
}

fn open(args: &Args, repository: &Repository, config: &WorktreeConfig) -> Outcome {
    if !repository.is_primary() {
        return Outcome::fail(
            String::new(),
            "crafty worktree: open must run from the primary checkout (the linked worktree cannot create siblings)\n"
                .to_string(),
        );
    }
    let Some(slug) = args
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Outcome::usage("open needs --slug SLUG".to_string());
    };
    if slug.contains(['/', '\\', ':', ' ']) || slug.contains("..") {
        return Outcome::usage(format!(
            "invalid slug {slug:?}: use letters, digits, `-`, `_` or `.`"
        ));
    }
    let branch = args
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("feat/{slug}"));
    if git(
        &repository.primary,
        &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
    )
    .is_ok()
    {
        return Outcome::fail(
            String::new(),
            format!("crafty worktree: branch `{branch}` already exists; pick another --branch or close the old worktree\n"),
        );
    }
    let target = match worktree_path(&repository.primary, config, slug) {
        Ok(target) => target,
        Err(message) => {
            return Outcome::fail(String::new(), format!("crafty worktree: {message}\n"))
        }
    };
    if target.exists() {
        return Outcome::fail(
            String::new(),
            format!("crafty worktree: {} already exists; remove it first (`crafty worktree close` from inside)\n", target.display()),
        );
    }
    let base = match &args.base {
        Some(base) => base.clone(),
        None => {
            let remote = format!("origin/{}", config.default_branch);
            if git(
                &repository.primary,
                &["rev-parse", "--verify", &format!("{remote}^{{commit}}")],
            )
            .is_ok()
            {
                remote
            } else {
                config.default_branch.clone()
            }
        }
    };
    if let Some(parent) = target.parent() {
        if let Err(error) = std::fs::create_dir_all(parent) {
            return Outcome::fail(
                String::new(),
                format!(
                    "crafty worktree: cannot create {}: {error}\n",
                    parent.display()
                ),
            );
        }
    }
    let target_text = target.display().to_string();
    if let Err(message) = git(
        &repository.primary,
        &["worktree", "add", "-b", &branch, &target_text, &base],
    ) {
        return Outcome::fail(String::new(), format!("crafty worktree: {message}\n"));
    }
    if args.json {
        return Outcome::ok(
            serde_json::json!({
                "ok": true,
                "path": target_text,
                "branch": branch,
                "base": base,
            })
            .to_string()
                + "\n",
        );
    }
    Outcome::ok(format!(
        "worktree opened: {target_text}\nbranch: {branch} (base {base})\nnext: cd \"{target_text}\"\n"
    ))
}

/// `<repo>-wt-<slug>` beside the primary checkout, or `worktree.root` when configured.
fn worktree_path(primary: &Path, config: &WorktreeConfig, slug: &str) -> Result<PathBuf, String> {
    let name = primary
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".to_string());
    let directory = format!("{name}-wt-{slug}");
    let parent = match config.root.as_deref() {
        Some(root) => {
            let root = Path::new(root);
            if root.is_absolute() {
                root.to_path_buf()
            } else {
                primary
                    .parent()
                    .map(|parent| parent.join(root))
                    .unwrap_or_else(|| root.to_path_buf())
            }
        }
        None => primary
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| format!("cannot find the parent directory of {}", primary.display()))?,
    };
    Ok(parent.join(directory))
}

fn list(args: &Args, repository: &Repository) -> Outcome {
    let mut entries = Vec::new();
    let mut text = String::new();
    for (index, entry) in repository.entries.iter().enumerate() {
        let primary = index == 0;
        let branch = entry
            .branch
            .clone()
            .unwrap_or_else(|| "(detached)".to_string());
        let dirty = match git(&entry.path, &["status", "--porcelain"]) {
            Ok(status) => !status.trim().is_empty(),
            Err(_) => true,
        };
        let current = paths_equal(&entry.path, &repository.toplevel);
        text.push_str(&format!(
            "{} {}  {branch}  {}  [{}]{}\n",
            if current { "*" } else { " " },
            entry.path.display(),
            if dirty { "dirty" } else { "clean" },
            if primary { "primary" } else { "linked" },
            if current { " (current)" } else { "" }
        ));
        entries.push(serde_json::json!({
            "path": entry.path.display().to_string(),
            "branch": branch,
            "dirty": dirty,
            "primary": primary,
            "current": current,
        }));
    }
    if args.json {
        Outcome::ok(serde_json::json!(entries).to_string() + "\n")
    } else {
        Outcome::ok(text)
    }
}

fn close(args: &Args, repository: &Repository) -> Outcome {
    if repository.is_primary() {
        return Outcome::fail(
            String::new(),
            "crafty worktree: close must run inside the linked worktree it removes\n".to_string(),
        );
    }
    let status = match git(&repository.toplevel, &["status", "--porcelain"]) {
        Ok(status) => status,
        Err(message) => {
            return Outcome::fail(String::new(), format!("crafty worktree: {message}\n"))
        }
    };
    if !status.trim().is_empty() && !args.force {
        let count = status
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count();
        return Outcome::fail(
            String::new(),
            format!(
                "crafty worktree: {} has {count} uncommitted change(s); commit or push them first, or pass --force to discard\n",
                repository.toplevel.display()
            ),
        );
    }
    let path = repository.toplevel.display().to_string();
    let mut arguments = vec!["worktree", "remove"];
    if args.force {
        arguments.push("--force");
    }
    arguments.push(&path);
    if let Err(message) = git(&repository.primary, &arguments) {
        return Outcome::fail(String::new(), format!("crafty worktree: {message}\n"));
    }
    Outcome::ok(format!("worktree removed: {path}\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    fn run_git(root: &Path, arguments: &[&str]) {
        let status = Command::new("git")
            .args(arguments)
            .current_dir(root)
            .status()
            .expect("git is required for this test");
        assert!(status.success(), "git {} failed", arguments.join(" "));
    }

    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    fn scratch_repository() -> Option<PathBuf> {
        if !git_available() {
            return None;
        }
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let directory =
            std::env::temp_dir().join(format!("crafty-worktree-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("create scratch repo");
        run_git(&directory, &["init", "-q", "-b", "main"]);
        run_git(&directory, &["config", "user.name", "Test"]);
        run_git(&directory, &["config", "user.email", "test@example.com"]);
        std::fs::write(directory.join("a.txt"), "base\n").expect("write file");
        run_git(&directory, &["add", "."]);
        run_git(&directory, &["commit", "-q", "-m", "chore: 初始化"]);
        Some(directory)
    }

    #[test]
    fn verdict_matrix() {
        let config = WorktreeConfig {
            enabled: true,
            root: None,
            default_branch: "main".to_string(),
        };
        let primary = Repository {
            toplevel: PathBuf::from("/repo"),
            primary: PathBuf::from("/repo"),
            branch: Some("feat/x".to_string()),
            entries: Vec::new(),
        };
        assert_eq!(verdict(&primary, &config, true), Verdict::FailPrimary);
        assert_eq!(verdict(&primary, &config, false), Verdict::FailPrimary);
        let on_main = Repository {
            branch: Some("main".to_string()),
            ..primary.clone()
        };
        assert_eq!(verdict(&on_main, &config, true), Verdict::FailPrimary);
        assert_eq!(
            verdict(&on_main, &config, false),
            Verdict::PassPrimaryOnDefault
        );
        let detached = Repository {
            branch: None,
            ..primary.clone()
        };
        assert_eq!(
            verdict(&detached, &config, true),
            Verdict::Pass("detached HEAD: the guard does not apply")
        );
        let linked = Repository {
            toplevel: PathBuf::from("/repo-wt-x"),
            primary: PathBuf::from("/repo"),
            branch: Some("feat/x".to_string()),
            entries: Vec::new(),
        };
        assert_eq!(
            verdict(&linked, &config, true),
            Verdict::Pass("linked worktree: authoring is allowed here")
        );
    }

    #[test]
    fn parse_porcelain_entries() {
        let text = "worktree /repo\nHEAD abc\nbranch refs/heads/main\n\nworktree /repo wt\nHEAD def\nbranch refs/heads/feat/x\n";
        let entries = parse_worktrees(text);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, PathBuf::from("/repo"));
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
        assert_eq!(entries[1].path, PathBuf::from("/repo wt"));
        assert_eq!(entries[1].branch.as_deref(), Some("feat/x"));
    }

    #[test]
    fn open_list_check_and_close_roundtrip() {
        let Some(root) = scratch_repository() else {
            return;
        };
        let root_text = root.display().to_string();
        let opened = execute(&arguments(&[
            "open", "--root", &root_text, "--slug", "demo", "--json",
        ]));
        assert_eq!(opened.exit, 0, "stderr: {}", opened.stderr);
        let payload: serde_json::Value = serde_json::from_str(&opened.stdout).expect("json");
        let path = payload["path"].as_str().expect("path").to_string();
        assert!(Path::new(&path).is_dir(), "worktree directory exists");
        assert_eq!(payload["branch"], "feat/demo");

        let guarded = execute(&arguments(&["check", "--root", &path]));
        assert_eq!(guarded.exit, 0, "stderr: {}", guarded.stderr);
        assert!(guarded.stdout.contains("linked worktree"));

        let guarded_primary = execute(&arguments(&["check", "--root", &root_text, "--hook"]));
        assert_eq!(guarded_primary.exit, 1);
        assert!(guarded_primary.stderr.contains("primary checkout"));

        let listed = execute(&arguments(&["list", "--root", &root_text, "--json"]));
        assert_eq!(listed.exit, 0);
        let entries: serde_json::Value = serde_json::from_str(&listed.stdout).expect("json");
        assert_eq!(entries.as_array().map(|values| values.len()), Some(2));

        let closed = execute(&arguments(&["close", "--root", &path]));
        assert_eq!(closed.exit, 0, "stderr: {}", closed.stderr);
        assert!(!Path::new(&path).exists(), "worktree removed");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dirty_worktree_close_is_refused_without_force() {
        let Some(root) = scratch_repository() else {
            return;
        };
        let root_text = root.display().to_string();
        let opened = execute(&arguments(&[
            "open", "--root", &root_text, "--slug", "dirty", "--json",
        ]));
        assert_eq!(opened.exit, 0, "stderr: {}", opened.stderr);
        let payload: serde_json::Value = serde_json::from_str(&opened.stdout).expect("json");
        let path = payload["path"].as_str().expect("path").to_string();
        std::fs::write(Path::new(&path).join("dirty.txt"), "change\n").expect("write");
        let closed = execute(&arguments(&["close", "--root", &path]));
        assert_eq!(closed.exit, 1);
        assert!(closed.stderr.contains("uncommitted"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn plain_check_fails_on_primary_feature_branch() {
        let Some(root) = scratch_repository() else {
            return;
        };
        run_git(&root, &["checkout", "-q", "-b", "feat/demo"]);
        let outcome = execute(&arguments(&[
            "check",
            "--root",
            &root.display().to_string(),
        ]));
        assert_eq!(outcome.exit, 1);
        assert!(outcome.stderr.contains("read-only"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn non_git_directory_passes_the_guard() {
        let directory = std::env::temp_dir().join(format!(
            "crafty-worktree-nogit-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&directory).expect("create");
        let outcome = execute(&arguments(&[
            "check",
            "--root",
            &directory.display().to_string(),
        ]));
        assert_eq!(outcome.exit, 0);
        assert!(outcome.stdout.contains("not a git repository"));
        let _ = std::fs::remove_dir_all(&directory);
    }
}
