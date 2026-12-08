//! `--flag` parsing for `crafty agent-plan`, the crate replacement for the inline event/trigger
//! parsing in the generated `agent.yml` workflows (Phase F4).
//!
//! Three modes share one parser: `decide` (the GitHub Actions outputs), `target` (validate the
//! dispatch target) and `plan` (extract the planner plan section from the host comments). The
//! accepted flag set is intentionally small because the generated workflows pass fixed commands;
//! every flag also has an environment fallback (`EVENT_JSON`, `EVENT_NAME`, `REPO`, `HOST_KIND`,
//! `GITHUB_OUTPUT`, `MANUAL_*`, `AUTO_APPLY`) so the workflow's `env:` block stays the input
//! contract and the command line stays readable.

/// The three behaviours of `crafty agent-plan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Decide,
    Target,
    Plan,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Args {
    pub mode: Option<Mode>,
    pub event: Option<String>,
    pub event_name: Option<String>,
    pub repo: Option<String>,
    pub host: Option<String>,
    pub config: Option<String>,
    pub outputs: Option<String>,
    pub target: Option<String>,
    pub comments: Option<String>,
    pub output: Option<String>,
    pub json: bool,
    pub help: bool,
}

pub(crate) const MAIN_USAGE: &str = "\
usage: crafty agent-plan <decide|target|plan> [args]

  decide   decide the one-shot agent roles from the event
           [--event FILE] [--event-name NAME] [--repo OWNER/REPO] [--host github|gitea]
           [--config PATH] [--outputs FILE] [--json]
           environment fallbacks: EVENT_JSON, EVENT_NAME, REPO, HOST_KIND, GITHUB_OUTPUT,
           MANUAL_ROLE, MANUAL_PHASE, MANUAL_TARGET, MANUAL_DRY, AUTO_APPLY
  target   validate a dispatch target [--target TARGET] [--repo OWNER/REPO]
  plan     extract the planner plan section [--comments FILE] [--output FILE]
";

pub(crate) const DECIDE_USAGE: &str = "\
usage: crafty agent-plan decide [--event FILE] [--event-name NAME] [--repo OWNER/REPO]
                                [--host github|gitea] [--config PATH] [--outputs FILE] [--json]
";

pub(crate) const TARGET_USAGE: &str = "\
usage: crafty agent-plan target --target TARGET [--repo OWNER/REPO]
";

pub(crate) const PLAN_USAGE: &str = "\
usage: crafty agent-plan plan --comments FILE --output FILE
";

/// A parse failure (`exit 2` in `main.rs`'s usage-error shape).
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
            "event" => args.event = Some(value("event")?),
            "event-name" => args.event_name = Some(value("event-name")?),
            "repo" => args.repo = Some(value("repo")?),
            "host" => args.host = Some(value("host")?),
            "config" => args.config = Some(value("config")?),
            "outputs" => args.outputs = Some(value("outputs")?),
            "target" => args.target = Some(value("target")?),
            "comments" => args.comments = Some(value("comments")?),
            "output" => args.output = Some(value("output")?),
            "json" => {
                if inline.is_some() {
                    return Err(UsageError(format!(
                        "argument --json: ignored explicit argument '{}'",
                        inline.unwrap_or_default()
                    )));
                }
                args.json = true;
            }
            other => {
                return Err(UsageError(format!("unrecognized arguments: --{other}")));
            }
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
            "decide" => Mode::Decide,
            "target" => Mode::Target,
            "plan" => Mode::Plan,
            other => {
                return Err(UsageError(format!(
                    "argument mode: invalid choice: '{other}' (choose from 'decide', 'target', 'plan')"
                )));
            }
        });
    }
    if let Some(host) = &args.host {
        if host != "github" && host != "gitea" {
            return Err(UsageError(format!(
                "argument --host: invalid choice: '{host}' (choose from 'github', 'gitea')"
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
    fn defaults_to_decide_and_reads_flags() {
        let parsed = parse_args(&strings(&["--event", "e.json", "--repo=o/r"])).expect("parse");
        assert_eq!(parsed.mode, None);
        assert_eq!(parsed.event.as_deref(), Some("e.json"));
        assert_eq!(parsed.repo.as_deref(), Some("o/r"));
        assert!(!parsed.json);
    }

    #[test]
    fn modes_and_help() {
        assert_eq!(
            parse_args(&strings(&["target"])).expect("parse").mode,
            Some(Mode::Target)
        );
        assert_eq!(
            parse_args(&strings(&["plan"])).expect("parse").mode,
            Some(Mode::Plan)
        );
        assert!(parse_args(&strings(&["--help"])).expect("parse").help);
        assert_eq!(
            parse_args(&[]).expect("parse").mode,
            None,
            "no mode means decide"
        );
    }

    #[test]
    fn rejects_bad_values() {
        assert_eq!(
            parse_args(&strings(&["--host", "bitbucket"]))
                .expect_err("bad host")
                .0,
            "argument --host: invalid choice: 'bitbucket' (choose from 'github', 'gitea')"
        );
        assert_eq!(
            parse_args(&strings(&["apply"])).expect_err("bad mode").0,
            "argument mode: invalid choice: 'apply' (choose from 'decide', 'target', 'plan')"
        );
        assert_eq!(
            parse_args(&strings(&["--bogus"]))
                .expect_err("unknown flag")
                .0,
            "unrecognized arguments: --bogus"
        );
        assert_eq!(
            parse_args(&strings(&["--event"]))
                .expect_err("missing value")
                .0,
            "argument --event: expected one argument"
        );
        assert_eq!(
            parse_args(&strings(&["--json=true"]))
                .expect_err("explicit value")
                .0,
            "argument --json: ignored explicit argument 'true'"
        );
    }
}
