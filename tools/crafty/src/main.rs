//! `crafty <subcommand>` — the single toolkit binary.
//!
//! Phase B implements `version` and `image-hash`; Phase C adds `report`, `workflow` and `check`;
//! Phase D1 adds `claim`, `history`, `wait` and `runtime`, Phase D2 adds `merge`; Phase E1 adds the
//! host family (`provision`, `host-provision`, `repo-context`, `gitea-env`, `tea-setup`,
//! `image-preflight`). Unknown flags are usage errors and no subcommand is a stub.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crafty_tools::{
    agent_plan, audit, check, claim, history, host_provision, image_hash, image_preflight, merge,
    provision, release, report, runtime, session, version, wait, workflow, worktree, EXIT_FAIL,
    EXIT_OK, EXIT_USAGE,
};

const USAGE: &str = "\
usage: crafty <subcommand> [args]

implemented:
  version [--skill-dir DIR] [--json]        crate version + skill metadata.version
  image-hash [--json] DIR [--extra DIR]...  deterministic hash of image inputs
  report --role ROLE --target T --result R  validate an agent result, render comment/label plan
  workflow repo|issue|pr|release ...        deterministic stage/gate checker
  check [repo|pr|state|ledger|commit] ...  drift check for a crafty framework
                                            (repo/--self-test/--baseline/--write-baseline; pr/state/ledger;
                                            commit: commit-subject and PR-title contract)
  claim --prs FILE|--pr N                   read-only duplicate-claim check
  history --base SHA --head SHA ...         PR branch-topology check
  wait --pr N [--until green|ready] ...     read-only CI/review watcher
  runtime --role ROLE ... | runtime pi      agent runtime wrapper + bundled pi adapter
  merge --pr N [--check|--merge|--enqueue]  risk-tiered merge decision/commit
  provision [github|gitea] [--apply]        labels + branch protection plan/apply (admin credentials)
  provision labels [--audit|--apply|--retire]
                                            label manifest audit/normalise/retired-label migration
  host-provision [--root DIR] [--check|--apply] [--self-test]
                                            verify a Gitea host read-only; provision on drift
  tea-setup [--root DIR] [--remote NAME]    register/reuse the tea login, print Gitea session env
  gitea-env [--root DIR] [--remote NAME]    print Gitea session env (no tea calls)
  repo-context [--remote NAME] [--remote-url URL] [--root DIR]
                                            infer server/owner/repo from the git remote
  image-preflight [--root DIR] [--marker-file PATH] [--image REF]
                                            verify the runner-image marker, toolchain and crate MSRV
  agent-plan decide|target|plan ...         decide the one-shot agent roles / validate a dispatch
                                            target / extract the planner plan section (agent.yml)
  release check|create|status ...           Gitea draft-release provisioning + commit-status gate
                                            through the `tea` CLI (release.yml/release-gate.yml)
  worktree check|open|list|close ...        checkout-isolation guard + linked-worktree helper
  audit --repo OWNER/REPO ...               keep the fixed-title dependency-audit issue
                                            (dependency-audit.yml, Gitea; `tea api` writes)
";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let code = match arguments.first().map(String::as_str) {
        Some("version") => command_version(&arguments[1..]),
        Some("image-hash") => command_image_hash(&arguments[1..]),
        Some("agent-plan") => agent_plan::command(&arguments[1..]),
        Some("audit") => audit::command(&arguments[1..]),
        Some("release") => release::command(&arguments[1..]),
        Some("report") => report::command(&arguments[1..]),
        Some("workflow") => workflow::command(&arguments[1..]),
        Some("check") => check::command(&arguments[1..]),
        Some("claim") => claim::command(&arguments[1..]),
        Some("history") => history::command(&arguments[1..]),
        Some("merge") => merge::command(&arguments[1..]),
        Some("runtime") => runtime::command(&arguments[1..]),
        Some("wait") => wait::command(&arguments[1..]),
        Some("worktree") => worktree::command(&arguments[1..]),
        Some("provision") => provision::command(&arguments[1..]),
        Some("host-provision") => host_provision::command(&arguments[1..]),
        Some("tea-setup") => session::command_tea_setup(&arguments[1..]),
        Some("gitea-env") => session::command_gitea_env(&arguments[1..]),
        Some("repo-context") => session::command_repo_context(&arguments[1..]),
        Some("image-preflight") => image_preflight::command(&arguments[1..]),
        Some("help" | "-h" | "--help") | None => {
            print!("{USAGE}");
            EXIT_OK
        }
        Some(other) => {
            eprintln!(
                "crafty: unknown subcommand `{other}`; run `crafty --help` for the implemented list"
            );
            EXIT_USAGE
        }
    };
    ExitCode::from(code as u8)
}

fn usage_error(message: &str) -> i32 {
    eprintln!("crafty: {message}");
    EXIT_USAGE
}

fn command_version(arguments: &[String]) -> i32 {
    let mut skill_dir: Option<PathBuf> = None;
    let mut json = false;
    let mut iter = arguments.iter();
    while let Some(item) = iter.next() {
        match item.as_str() {
            "--json" => json = true,
            "--skill-dir" => match iter.next() {
                Some(value) => skill_dir = Some(PathBuf::from(value)),
                None => return usage_error("--skill-dir needs a directory"),
            },
            other if other.starts_with("--skill-dir=") => {
                skill_dir = Some(PathBuf::from(&other["--skill-dir=".len()..]));
            }
            other if other.starts_with('-') => {
                return usage_error(&format!("unknown flag for version: {other}"));
            }
            other => return usage_error(&format!("unexpected argument for version: {other}")),
        }
    }
    let skill_dir = match skill_dir.or_else(discover_skill_dir) {
        Some(path) => path,
        None => {
            eprintln!(
                "crafty: cannot locate SKILL.md; pass --skill-dir pointing at the crafty skill"
            );
            return EXIT_FAIL;
        }
    };
    let skill = match version::skill_version(&skill_dir) {
        Ok(value) => value,
        Err(message) => {
            eprintln!("crafty: {message}");
            return EXIT_FAIL;
        }
    };
    if json {
        println!(
            "{}",
            serde_json::json!({"toolkit": version::crate_version(), "skill": skill})
        );
    } else {
        println!("crafty-tools {} (skill {skill})", version::crate_version());
    }
    EXIT_OK
}

fn discover_skill_dir() -> Option<PathBuf> {
    let mut current = std::env::current_dir().ok()?;
    loop {
        if current.join("SKILL.md").is_file() {
            return Some(current);
        }
        if !current.pop() {
            return None;
        }
    }
}

fn command_image_hash(arguments: &[String]) -> i32 {
    let mut root: Option<PathBuf> = None;
    let mut extras: Vec<PathBuf> = Vec::new();
    let mut json = false;
    let mut iter = arguments.iter();
    while let Some(item) = iter.next() {
        match item.as_str() {
            "--json" => json = true,
            "--extra" => match iter.next() {
                Some(value) => extras.push(PathBuf::from(value)),
                None => return usage_error("--extra needs a directory"),
            },
            other if other.starts_with("--extra=") => {
                extras.push(PathBuf::from(&other["--extra=".len()..]));
            }
            other if other.starts_with('-') => {
                return usage_error(&format!("unknown flag for image-hash: {other}"));
            }
            other => {
                if root.is_some() {
                    return usage_error(&format!("unexpected extra argument: {other}"));
                }
                root = Some(PathBuf::from(other));
            }
        }
    }
    let Some(root) = root else {
        return usage_error("image-hash needs a source directory");
    };
    for directory in std::iter::once(&root).chain(extras.iter()) {
        if !directory.is_dir() {
            return usage_error(&format!("{} is not a directory", display(directory)));
        }
    }
    match image_hash::image_hash(&root, &extras) {
        Ok(result) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"hash": result.hash, "files": result.files})
                );
            } else {
                println!("{}", result.hash);
            }
            EXIT_OK
        }
        Err(error) => {
            eprintln!("crafty: cannot hash {}: {error}", display(&root));
            EXIT_FAIL
        }
    }
}

fn display(path: &Path) -> String {
    path.display().to_string()
}
