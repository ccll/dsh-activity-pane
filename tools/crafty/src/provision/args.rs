//! Flags for `crafty provision`, merging the `apply-protection.sh` and `gitea_provision.py`
//! option sets into one CLI. The positional host (`provision github|gitea`) and `--host` are the
//! same thing; a mismatch with `.crafty.json hosting.kind` is refused (`apply-protection.sh`
//! wording). Credentials are never argv: `--token-file`/`--api-key-file` name files, the values
//! come from the environment or from owner files under `~/.config/` (`gitea_provision.py`'s
//! `--admin-token` value flag and `--server`-only token are deliberately not carried over).

use std::path::PathBuf;

/// `apply-protection.sh --no-merge-queue/--merge-queue`; `Auto` is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MergeQueue {
    Auto,
    Off,
    On,
}

#[derive(Debug, Clone)]
pub(crate) struct Args {
    pub host: Option<String>,
    pub config: PathBuf,
    pub slug: Option<String>,
    pub branch: Option<String>,
    pub apply: bool,
    pub dry_run: bool,
    pub merge_queue: MergeQueue,
    pub server: Option<String>,
    pub token_file: Option<String>,
    pub api_key_file: Option<String>,
    pub help: bool,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            host: None,
            config: PathBuf::from(".crafty.json"),
            slug: None,
            branch: None,
            apply: false,
            dry_run: false,
            merge_queue: MergeQueue::Auto,
            server: None,
            token_file: None,
            api_key_file: None,
            help: false,
        }
    }
}

pub(crate) type Result<T> = std::result::Result<T, String>;

fn value<'a>(iter: &mut std::slice::Iter<'a, String>, flag: &str) -> Result<&'a str> {
    iter.next()
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} needs a value"))
}

/// Parse the arguments; `Err` carries a usage message (exit 2).
pub(crate) fn parse(arguments: &[String]) -> Result<Args> {
    let mut args = Args::default();
    let mut iter = arguments.iter();
    let mut positional = Vec::new();
    while let Some(argument) = iter.next() {
        let argument = argument.as_str();
        match argument {
            "-h" | "--help" => args.help = true,
            "--apply" => args.apply = true,
            "--dry-run" => args.dry_run = true,
            "--no-merge-queue" => args.merge_queue = MergeQueue::Off,
            "--merge-queue" => args.merge_queue = MergeQueue::On,
            "--config" => args.config = PathBuf::from(value(&mut iter, "--config")?),
            "--slug" => args.slug = Some(value(&mut iter, "--slug")?.to_string()),
            "--branch" => args.branch = Some(value(&mut iter, "--branch")?.to_string()),
            "--host" => args.host = Some(value(&mut iter, "--host")?.to_string()),
            "--server" => args.server = Some(value(&mut iter, "--server")?.to_string()),
            "--token-file" => args.token_file = Some(value(&mut iter, "--token-file")?.to_string()),
            "--api-key-file" => {
                args.api_key_file = Some(value(&mut iter, "--api-key-file")?.to_string())
            }
            other if other.starts_with("--config=") => {
                args.config = PathBuf::from(&other["--config=".len()..]);
            }
            other if other.starts_with("--slug=") => {
                args.slug = Some(other["--slug=".len()..].to_string());
            }
            other if other.starts_with("--branch=") => {
                args.branch = Some(other["--branch=".len()..].to_string());
            }
            other if other.starts_with("--host=") => {
                args.host = Some(other["--host=".len()..].to_string());
            }
            other if other.starts_with("--server=") => {
                args.server = Some(other["--server=".len()..].to_string());
            }
            other if other.starts_with("--token-file=") => {
                args.token_file = Some(other["--token-file=".len()..].to_string());
            }
            other if other.starts_with("--api-key-file=") => {
                args.api_key_file = Some(other["--api-key-file=".len()..].to_string());
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown flag for provision: {other}"));
            }
            other => positional.push(other.to_string()),
        }
    }
    for item in positional {
        match item.as_str() {
            "github" | "gitea" if args.host.is_none() => args.host = Some(item),
            "github" | "gitea" => {
                return Err(format!(
                    "unexpected argument for provision: {item} (host already given)"
                ));
            }
            other => return Err(format!("unexpected argument for provision: {other}")),
        }
    }
    if args.apply && args.dry_run {
        return Err("--apply and --dry-run are mutually exclusive".to_string());
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn parses_host_flags_and_positionals() {
        assert_eq!(parse(&arguments(&[])).unwrap().host, None);
        assert_eq!(
            parse(&arguments(&["gitea"])).unwrap().host.as_deref(),
            Some("gitea")
        );
        assert_eq!(
            parse(&arguments(&["--host", "github"]))
                .unwrap()
                .host
                .as_deref(),
            Some("github")
        );
        assert_eq!(
            parse(&arguments(&["--host=github"]))
                .unwrap()
                .host
                .as_deref(),
            Some("github")
        );
    }

    #[test]
    fn parses_modes_and_paths() {
        let args = parse(&arguments(&[
            "gitea",
            "--apply",
            "--config",
            "cfg.json",
            "--slug=acme/demo",
            "--branch",
            "dev",
            "--server=https://host",
            "--token-file",
            "token",
            "--merge-queue",
        ]))
        .unwrap();
        assert!(args.apply);
        assert_eq!(args.config, PathBuf::from("cfg.json"));
        assert_eq!(args.slug.as_deref(), Some("acme/demo"));
        assert_eq!(args.branch.as_deref(), Some("dev"));
        assert_eq!(args.server.as_deref(), Some("https://host"));
        assert_eq!(args.token_file.as_deref(), Some("token"));
        assert_eq!(args.merge_queue, MergeQueue::On);
        assert_eq!(
            parse(&arguments(&["--no-merge-queue"]))
                .unwrap()
                .merge_queue,
            MergeQueue::Off
        );
    }

    #[test]
    fn rejects_conflicts_and_unknown_flags() {
        assert_eq!(
            parse(&arguments(&["--apply", "--dry-run"])).unwrap_err(),
            "--apply and --dry-run are mutually exclusive"
        );
        assert!(parse(&arguments(&["--bogus"])).is_err());
        assert!(parse(&arguments(&["other"])).is_err());
        assert!(parse(&arguments(&["github", "gitea"])).is_err());
        assert_eq!(
            parse(&arguments(&["--config"])).unwrap_err(),
            "--config needs a value"
        );
    }
}
