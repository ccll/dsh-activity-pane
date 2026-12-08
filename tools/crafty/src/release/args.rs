//! `--flag` parsing for `crafty release`, the crate replacement for the inline Gitea release
//! provisioning in the generated `release.yml`/`release-gate.yml` workflows (Phase F4).
//!
//! Three modes: `check` (refuse an existing published release, note a reusable draft), `create`
//! (draft release + asset upload through `tea`), `status` (verify the recorded aggregate CI commit
//! status for the tag's commit). GitHub keeps its `gh release` porcelain and does not use this
//! command.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Check,
    Create,
    Status,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Args {
    pub mode: Option<Mode>,
    pub tag: Option<String>,
    pub repo: Option<String>,
    pub host: Option<String>,
    pub id_file: Option<String>,
    pub dist: Option<String>,
    pub artifact_glob: Option<String>,
    pub artifact: Vec<String>,
    pub checksum: Option<String>,
    pub notes_file: Option<String>,
    pub title: Option<String>,
    pub sha: Option<String>,
    pub context: Option<String>,
    pub json: bool,
    pub help: bool,
}

pub(crate) const MAIN_USAGE: &str = "\
usage: crafty release <check|create|status> [args]

  check  --tag TAG [--repo OWNER/REPO] [--id-file PATH] [--host gitea]
  create --tag TAG --artifact-glob GLOB [--artifact PATH]... [--checksum PATH]
         [--dist DIR] [--notes-file PATH] [--title TITLE] [--repo OWNER/REPO] [--host gitea]
  status --sha SHA --context CONTEXT [--repo OWNER/REPO] [--host gitea]

The command provisions Gitea releases through the `tea` CLI (no HTTP/TLS in the toolkit);
environment fallbacks: TAG, SHA, STATUS_CONTEXT, GITEA_REPO/GITHUB_REPOSITORY.
";

pub(crate) const CHECK_USAGE: &str = "\
usage: crafty release check --tag TAG [--repo OWNER/REPO] [--id-file PATH] [--host gitea]
";

pub(crate) const CREATE_USAGE: &str = "\
usage: crafty release create --tag TAG --artifact-glob GLOB [--artifact PATH]...
                             [--checksum PATH] [--dist DIR] [--notes-file PATH] [--title TITLE]
                             [--repo OWNER/REPO] [--host gitea]
";

pub(crate) const STATUS_USAGE: &str = "\
usage: crafty release status --sha SHA --context CONTEXT [--repo OWNER/REPO] [--host gitea]
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UsageError(pub String);

impl std::fmt::Display for UsageError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

pub(crate) fn parse_args(arguments: &[String]) -> Result<Args, UsageError> {
    let mut args = Args::default();
    let mut positionals: Vec<String> = Vec::new();
    let mut iter = arguments.iter();
    while let Some(token) = iter.next() {
        if token == "-h" || token == "--help" {
            args.help = true;
            continue;
        }
        if token == "--" {
            for rest in iter.by_ref() {
                positionals.push(rest.clone());
            }
            break;
        }
        let Some(body) = token.strip_prefix("--") else {
            positionals.push(token.clone());
            continue;
        };
        let (name, inline) = match body.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (body, None),
        };
        let mut value = |flag: &str| -> Result<String, UsageError> {
            if let Some(inline) = inline.clone() {
                return Ok(inline);
            }
            match iter.next() {
                Some(next) => Ok(next.clone()),
                None => Err(UsageError(format!(
                    "argument --{flag}: expected one argument"
                ))),
            }
        };
        match name {
            "tag" => args.tag = Some(value("tag")?),
            "repo" => args.repo = Some(value("repo")?),
            "host" => args.host = Some(value("host")?),
            "id-file" => args.id_file = Some(value("id-file")?),
            "dist" => args.dist = Some(value("dist")?),
            "artifact-glob" => args.artifact_glob = Some(value("artifact-glob")?),
            "artifact" => args.artifact.push(value("artifact")?),
            "checksum" => args.checksum = Some(value("checksum")?),
            "notes-file" => args.notes_file = Some(value("notes-file")?),
            "title" => args.title = Some(value("title")?),
            "sha" => args.sha = Some(value("sha")?),
            "context" => args.context = Some(value("context")?),
            "json" => {
                if inline.is_some() {
                    return Err(UsageError(format!(
                        "argument --json: ignored explicit argument '{}'",
                        inline.unwrap_or_default()
                    )));
                }
                args.json = true;
            }
            other => return Err(UsageError(format!("unrecognized arguments: --{other}"))),
        }
    }
    if positionals.len() > 1 {
        return Err(UsageError(format!(
            "unrecognized arguments: {}",
            positionals[1..].join(" ")
        )));
    }
    if let Some(mode) = positionals.first() {
        args.mode = Some(match mode.as_str() {
            "check" => Mode::Check,
            "create" => Mode::Create,
            "status" => Mode::Status,
            other => {
                return Err(UsageError(format!(
                    "argument mode: invalid choice: '{other}' (choose from 'check', 'create', 'status')"
                )));
            }
        });
    }
    if let Some(host) = &args.host {
        if host != "gitea" {
            return Err(UsageError(format!(
                "argument --host: invalid choice: '{host}' (the command provisions Gitea releases; GitHub uses gh release)"
            )));
        }
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn parses_modes_and_repeated_artifacts() {
        let parsed = parse_args(&strings(&[
            "create",
            "--tag",
            "v1",
            "--artifact",
            "dist/a",
            "--artifact=dist/b",
            "--artifact-glob",
            "*.tar.gz",
        ]))
        .expect("parse");
        assert_eq!(parsed.mode, Some(Mode::Create));
        assert_eq!(parsed.tag.as_deref(), Some("v1"));
        assert_eq!(
            parsed.artifact,
            vec!["dist/a".to_string(), "dist/b".to_string()]
        );
        assert_eq!(parsed.artifact_glob.as_deref(), Some("*.tar.gz"));
    }

    #[test]
    fn rejects_bad_values() {
        assert_eq!(
            parse_args(&strings(&["status", "--host", "github"]))
                .expect_err("host")
                .0,
            "argument --host: invalid choice: 'github' (the command provisions Gitea releases; GitHub uses gh release)"
        );
        assert_eq!(
            parse_args(&strings(&["apply"])).expect_err("mode").0,
            "argument mode: invalid choice: 'apply' (choose from 'check', 'create', 'status')"
        );
        assert_eq!(
            parse_args(&strings(&["--tag"])).expect_err("missing").0,
            "argument --tag: expected one argument"
        );
    }
}
