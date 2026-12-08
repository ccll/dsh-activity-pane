//! `--flag` parsing for `crafty audit`, the crate replacement for the inline dependency-audit
//! issue upsert in the generated Gitea `dependency-audit.yml` (Phase F4).

#[derive(Debug, Clone, Default)]
pub(crate) struct Args {
    pub repo: Option<String>,
    pub label: Option<String>,
    pub title: Option<String>,
    pub rc_file: Option<String>,
    pub findings_file: Option<String>,
    pub sha: Option<String>,
    pub run_url: Option<String>,
    pub host: Option<String>,
    pub json: bool,
    pub help: bool,
}

pub(crate) const USAGE: &str = "\
usage: crafty audit --repo OWNER/REPO [--label dependencies] [--title TITLE]
                    [--rc-file audit.rc] [--findings-file audit.txt]
                    [--sha SHA] [--run-url URL] [--host gitea] [--json]

Keeps ONE fixed-title issue labelled `dependencies`: a clean run comments and closes it, findings
comment or open it, and a failed audit command that printed nothing keeps the issue open with the
tooling failure. Gitea only; every write is a `tea api` subprocess.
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
    let mut iter = arguments.iter();
    while let Some(token) = iter.next() {
        if token == "-h" || token == "--help" {
            args.help = true;
            continue;
        }
        let Some(body) = token.strip_prefix("--") else {
            return Err(UsageError(format!("unrecognized arguments: {token}")));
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
            "repo" => args.repo = Some(value("repo")?),
            "label" => args.label = Some(value("label")?),
            "title" => args.title = Some(value("title")?),
            "rc-file" => args.rc_file = Some(value("rc-file")?),
            "findings-file" => args.findings_file = Some(value("findings-file")?),
            "sha" => args.sha = Some(value("sha")?),
            "run-url" => args.run_url = Some(value("run-url")?),
            "host" => args.host = Some(value("host")?),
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
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn parses_the_audit_flags() {
        let parsed = parse_args(&strings(&[
            "--repo",
            "owner/repo",
            "--rc-file=audit.rc",
            "--label",
            "dependencies",
        ]))
        .expect("parse");
        assert_eq!(parsed.repo.as_deref(), Some("owner/repo"));
        assert_eq!(parsed.rc_file.as_deref(), Some("audit.rc"));
        assert_eq!(parsed.label.as_deref(), Some("dependencies"));
        assert_eq!(
            parse_args(&strings(&["positional"]))
                .expect_err("positional")
                .0,
            "unrecognized arguments: positional"
        );
    }
}
