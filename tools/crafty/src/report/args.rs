//! `--flag` parsing for `crafty report`, matching the Python tool's `argparse` contract: the same
//! option names, defaults, choices, required set, mutually exclusive `--dry-run`/`--apply`, long
//! option abbreviation, `--flag=value` form, and the same error wording/exit classification (the
//! Python parser turns every usage error into a `ReportError`, i.e. exit 1).

use crate::report::json;
use crate::report::target::{Host, Kind};
use crate::report::validate::{Phase, Role};
use crate::report::ReportError;

pub(crate) type Result<T> = std::result::Result<T, ReportError>;

#[derive(Debug, Clone)]
pub(crate) struct Args {
    pub role: Role,
    pub phase: Option<Phase>,
    pub target: String,
    pub result: String,
    pub host: Option<Host>,
    pub headings: Option<String>,
    pub plan_file: Option<String>,
    pub repo: Option<String>,
    pub kind: Option<Kind>,
    pub current_labels: Option<String>,
    pub apply: bool,
    pub json: bool,
    pub output: Option<String>,
}

pub(crate) enum Action {
    Help,
    Run(Args),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OptionId {
    Help,
    Role,
    Phase,
    Target,
    Result,
    Host,
    Headings,
    PlanFile,
    Repo,
    Kind,
    CurrentLabels,
    DryRun,
    Apply,
    Json,
    Output,
}

/// Declaration order matters: `argparse` lists ambiguous abbreviations in the order the options
/// were added, with the automatic `--help` first.
const OPTIONS: [(&str, OptionId); 15] = [
    ("--help", OptionId::Help),
    ("--role", OptionId::Role),
    ("--phase", OptionId::Phase),
    ("--target", OptionId::Target),
    ("--result", OptionId::Result),
    ("--host", OptionId::Host),
    ("--headings", OptionId::Headings),
    ("--plan-file", OptionId::PlanFile),
    ("--repo", OptionId::Repo),
    ("--kind", OptionId::Kind),
    ("--current-labels", OptionId::CurrentLabels),
    ("--dry-run", OptionId::DryRun),
    ("--apply", OptionId::Apply),
    ("--json", OptionId::Json),
    ("--output", OptionId::Output),
];

impl OptionId {
    fn takes_value(self) -> bool {
        !matches!(
            self,
            OptionId::Help | OptionId::DryRun | OptionId::Apply | OptionId::Json
        )
    }
}

enum Resolved<'a> {
    Known(OptionId, &'a str),
    Unknown,
    Ambiguous(Vec<&'a str>),
}

fn resolve_option<'a>(long_name: &str) -> Resolved<'a> {
    if let Some((name, id)) = OPTIONS.iter().find(|(name, _)| *name == long_name) {
        return Resolved::Known(*id, name);
    }
    let matches: Vec<&str> = OPTIONS
        .iter()
        .filter(|(name, _)| name.starts_with(long_name))
        .map(|(name, _)| *name)
        .collect();
    match matches.len() {
        0 => Resolved::Unknown,
        1 => {
            let name = matches[0];
            let id = OPTIONS
                .iter()
                .find(|(candidate, _)| *candidate == name)
                .map(|(_, id)| *id)
                .expect("matched option exists");
            Resolved::Known(id, name)
        }
        _ => Resolved::Ambiguous(matches),
    }
}

fn invalid_choice(option: &str, value: &str, choices: &[&str]) -> ReportError {
    let rendered: Vec<String> = choices
        .iter()
        .map(|choice| json::py_str_repr(choice))
        .collect();
    ReportError(format!(
        "argument {option}: invalid choice: {} (choose from {})",
        json::py_str_repr(value),
        rendered.join(", ")
    ))
}

/// argparse accepts a token starting with `-` as an option value when it looks like a negative
/// number (`-1`, `-1.5`, ...); anything else starting with `-` is parsed as an option.
fn is_value(argument: &str) -> bool {
    if argument == "-" || !argument.starts_with('-') {
        return true;
    }
    let Some(rest) = argument.strip_prefix('-') else {
        return false;
    };
    if !rest.is_empty() && rest.chars().all(|character| character.is_ascii_digit()) {
        return true;
    }
    match rest.split_once('.') {
        Some((whole, fraction)) => {
            whole.chars().all(|character| character.is_ascii_digit())
                && !fraction.is_empty()
                && fraction.chars().all(|character| character.is_ascii_digit())
        }
        None => false,
    }
}

struct ParsedState {
    role: Option<Role>,
    phase: Option<Phase>,
    target: Option<String>,
    result: Option<String>,
    host: Option<Host>,
    headings: Option<String>,
    plan_file: Option<String>,
    repo: Option<String>,
    kind: Option<Kind>,
    current_labels: Option<String>,
    dry_run: bool,
    apply: bool,
    json: bool,
    output: Option<String>,
}

impl ParsedState {
    fn set(&mut self, id: OptionId, option: &str, value: &str) -> Result<()> {
        match id {
            OptionId::Role => {
                self.role = Some(
                    Role::parse(value)
                        .ok_or_else(|| invalid_choice(option, value, &role_choices()))?,
                );
            }
            OptionId::Phase => {
                self.phase = Some(
                    Phase::parse(value)
                        .ok_or_else(|| invalid_choice(option, value, &["plan", "code"]))?,
                );
            }
            OptionId::Target => self.target = Some(value.to_string()),
            OptionId::Result => self.result = Some(value.to_string()),
            OptionId::Host => {
                self.host = Some(match value {
                    "github" => Host::Github,
                    "gitea" => Host::Gitea,
                    _ => return Err(invalid_choice(option, value, &["github", "gitea"])),
                });
            }
            OptionId::Headings => self.headings = Some(value.to_string()),
            OptionId::PlanFile => self.plan_file = Some(value.to_string()),
            OptionId::Repo => self.repo = Some(value.to_string()),
            OptionId::Kind => {
                self.kind = Some(match value {
                    "issue" => Kind::Issue,
                    "pr" => Kind::Pr,
                    _ => return Err(invalid_choice(option, value, &["issue", "pr"])),
                });
            }
            OptionId::CurrentLabels => self.current_labels = Some(value.to_string()),
            OptionId::Output => self.output = Some(value.to_string()),
            OptionId::Help | OptionId::DryRun | OptionId::Apply | OptionId::Json => {
                unreachable!("flags are handled before set")
            }
        }
        Ok(())
    }

    fn set_flag(&mut self, id: OptionId) {
        match id {
            OptionId::DryRun => self.dry_run = true,
            OptionId::Apply => self.apply = true,
            OptionId::Json => self.json = true,
            _ => unreachable!("only flags reach set_flag"),
        }
    }
}

fn role_choices() -> Vec<&'static str> {
    Role::ALL.iter().map(|role| role.as_str()).collect()
}

/// Parse the argument vector. Usage errors are [`ReportError`]s, mirroring the Python parser's
/// `ReportArgumentParser.error` override (exit 1, not argparse's usual 2).
pub(crate) fn parse_args(arguments: &[String]) -> Result<Action> {
    let mut state = ParsedState {
        role: None,
        phase: None,
        target: None,
        result: None,
        host: None,
        headings: None,
        plan_file: None,
        repo: None,
        kind: None,
        current_labels: None,
        dry_run: false,
        apply: false,
        json: false,
        output: None,
    };
    let mut extras: Vec<String> = Vec::new();
    let mut index = 0;
    while index < arguments.len() {
        let token = &arguments[index];
        index += 1;
        if token == "-h" || token == "--help" {
            return Ok(Action::Help);
        }
        if token == "--" {
            // argparse keeps the `--` itself in the unrecognized list.
            extras.push(token.clone());
            extras.extend(arguments[index..].iter().cloned());
            break;
        }
        let Some(without_prefix) = token.strip_prefix("--") else {
            extras.push(token.clone());
            continue;
        };
        let (long_name, inline_value) = match without_prefix.split_once('=') {
            Some((name, value)) => (format!("--{name}"), Some(value.to_string())),
            None => (format!("--{without_prefix}"), None),
        };
        let (id, canonical) = match resolve_option(&long_name) {
            Resolved::Known(id, canonical) => (id, canonical),
            Resolved::Unknown => {
                extras.push(token.clone());
                continue;
            }
            Resolved::Ambiguous(matches) => {
                return Err(ReportError(format!(
                    "ambiguous option: {long_name} could match {}",
                    matches.join(", ")
                )));
            }
        };
        if id == OptionId::Help {
            if let Some(value) = inline_value {
                return Err(ReportError(format!(
                    "argument {canonical}: ignored explicit argument {}",
                    json::py_str_repr(&value)
                )));
            }
            return Ok(Action::Help);
        }
        if !id.takes_value() {
            if let Some(value) = inline_value {
                return Err(ReportError(format!(
                    "argument {canonical}: ignored explicit argument {}",
                    json::py_str_repr(&value)
                )));
            }
            state.set_flag(id);
            continue;
        }
        let value = match inline_value {
            Some(value) => value,
            None => {
                let Some(candidate) = arguments.get(index) else {
                    return Err(ReportError(format!(
                        "argument {canonical}: expected one argument"
                    )));
                };
                if !is_value(candidate) {
                    return Err(ReportError(format!(
                        "argument {canonical}: expected one argument"
                    )));
                }
                index += 1;
                candidate.clone()
            }
        };
        state.set(id, canonical, &value)?;
    }

    let mut missing = Vec::new();
    if state.role.is_none() {
        missing.push("--role");
    }
    if state.target.is_none() {
        missing.push("--target");
    }
    if state.result.is_none() {
        missing.push("--result");
    }
    if !missing.is_empty() {
        return Err(ReportError(format!(
            "the following arguments are required: {}",
            missing.join(", ")
        )));
    }
    if !extras.is_empty() {
        return Err(ReportError(format!(
            "unrecognized arguments: {}",
            extras.join(" ")
        )));
    }
    if state.apply && state.dry_run {
        return Err(ReportError(
            "--dry-run and --apply are mutually exclusive".to_string(),
        ));
    }
    Ok(Action::Run(Args {
        role: state.role.expect("required role checked"),
        phase: state.phase,
        target: state.target.expect("required target checked"),
        result: state.result.expect("required result checked"),
        host: state.host,
        headings: state.headings,
        plan_file: state.plan_file,
        repo: state.repo,
        kind: state.kind,
        current_labels: state.current_labels,
        apply: state.apply,
        json: state.json,
        output: state.output,
    }))
}

pub(crate) const HELP: &str = "\
usage: crafty report [-h] --role {planner,reviewer,implementer,verifier,integrator,researcher}
                     [--phase {plan,code}] --target TARGET --result RESULT
                     [--host {github,gitea}] [--headings HEADINGS] [--plan-file PLAN_FILE]
                     [--repo REPO] [--kind {issue,pr}] [--current-labels CURRENT_LABELS]
                     [--dry-run | --apply] [--json] [--output OUTPUT]

Validate an agent result and turn it into an issue/PR comment plus labels.
Dry-run by default: prints the comment, label plan and host commands. --apply executes gh/tea.

options:
  -h, --help            show this help message and exit
  --role {planner,reviewer,implementer,verifier,integrator,researcher}
  --phase {plan,code}   required for reviewer: plan or code
  --target TARGET       owner/repo#12, an issue/PR URL, or a number with --repo
  --result RESULT       result JSON path, or - for stdin
  --host {github,gitea}
  --headings HEADINGS   JSON map: section id -> project-language heading
  --plan-file PLAN_FILE planner comment plan section body; reviewer phase=plan computes plan_sha
  --repo REPO           owner/repo, when --target is a bare number
  --kind {issue,pr}     object kind; URL/role inference is used when omitted
  --current-labels CURRENT_LABELS
                        comma-separated current labels; required for dry-run stage transitions
  --dry-run             default; no host writes
  --apply               execute gh/tea commands
  --json                print the plan as JSON
  --output OUTPUT       write the dry-run plan to this file
";

#[cfg(test)]
mod tests {
    use super::*;

    fn args(arguments: &[&str]) -> Vec<String> {
        arguments
            .iter()
            .map(|argument| (*argument).to_string())
            .collect()
    }

    fn parse(arguments: &[&str]) -> Result<Action> {
        parse_args(&args(arguments))
    }

    fn error(arguments: &[&str]) -> String {
        match parse(arguments) {
            Err(error) => error.0,
            Ok(_) => panic!("must be rejected: {arguments:?}"),
        }
    }

    #[test]
    fn parses_the_documented_invocation() {
        let Action::Run(parsed) = parse(&[
            "--role",
            "reviewer",
            "--phase",
            "plan",
            "--target",
            "owner/repo#12",
            "--result",
            "result.json",
            "--plan-file",
            "plan.txt",
            "--current-labels",
            "stage:planned",
            "--host",
            "gitea",
            "--kind",
            "issue",
            "--headings",
            "headings.json",
            "--repo",
            "owner/repo",
            "--json",
            "--dry-run",
            "--output",
            "plan.md",
        ])
        .expect("parses") else {
            panic!("expected Run");
        };
        assert_eq!(parsed.role, Role::Reviewer);
        assert_eq!(parsed.phase, Some(Phase::Plan));
        assert_eq!(parsed.target, "owner/repo#12");
        assert_eq!(parsed.result, "result.json");
        assert_eq!(parsed.host, Some(Host::Gitea));
        assert_eq!(parsed.kind, Some(Kind::Issue));
        assert_eq!(parsed.plan_file.as_deref(), Some("plan.txt"));
        assert_eq!(parsed.current_labels.as_deref(), Some("stage:planned"));
        assert!(parsed.json);
        assert!(!parsed.apply);
    }

    #[test]
    fn flags_default_to_false_and_values_to_none() {
        let Action::Run(parsed) = parse(&[
            "--role",
            "planner",
            "--target",
            "owner/repo#12",
            "--result",
            "-",
        ])
        .expect("parses") else {
            panic!("expected Run");
        };
        assert_eq!(parsed.role, Role::Planner);
        assert_eq!(parsed.phase, None);
        assert_eq!(parsed.host, None);
        assert_eq!(parsed.current_labels, None);
        assert_eq!(parsed.output, None);
        assert!(!parsed.apply);
        assert!(!parsed.json);
    }

    #[test]
    fn empty_current_labels_is_distinct_from_omitted() {
        let Action::Run(parsed) = parse(&[
            "--role",
            "planner",
            "--target",
            "owner/repo#12",
            "--result",
            "r.json",
            "--current-labels",
            "",
        ])
        .expect("parses") else {
            panic!("expected Run");
        };
        assert_eq!(parsed.current_labels.as_deref(), Some(""));
    }

    #[test]
    fn equals_form_and_abbreviations_match_argparse() {
        let Action::Run(parsed) =
            parse(&["--ro=planner", "--tar", "owner/repo#12", "--res", "r.json"])
                .expect("abbreviated long options parse")
        else {
            panic!("expected Run");
        };
        assert_eq!(parsed.role, Role::Planner);
        assert_eq!(parsed.target, "owner/repo#12");
        assert_eq!(parsed.result, "r.json");
    }

    #[test]
    fn usage_errors_match_python_argparse() {
        assert_eq!(
            error(&[]),
            "the following arguments are required: --role, --target, --result"
        );
        assert_eq!(
            error(&["--bogus"]),
            "the following arguments are required: --role, --target, --result"
        );
        assert_eq!(
            error(&["--role", "bogus", "--target", "x#1", "--result", "r"]),
            "argument --role: invalid choice: 'bogus' (choose from 'planner', 'reviewer', 'implementer', 'verifier', 'integrator', 'researcher')"
        );
        assert_eq!(error(&["--role"]), "argument --role: expected one argument");
        assert_eq!(
            error(&[
                "--role",
                "planner",
                "--target",
                "owner/repo#12",
                "--result",
                "x",
                "--bogus",
                "extra"
            ]),
            "unrecognized arguments: --bogus extra"
        );
        assert_eq!(
            error(&[
                "--role",
                "planner",
                "--target",
                "owner/repo#12",
                "--result",
                "r",
                "--current-labels",
                "x",
                "--",
                "extra"
            ]),
            "unrecognized arguments: -- extra"
        );
        assert_eq!(
            error(&[
                "--role",
                "planner",
                "--target",
                "owner/repo#12",
                "--result",
                "r",
                "--json=true"
            ]),
            "argument --json: ignored explicit argument 'true'"
        );
        assert_eq!(
            error(&[
                "--role",
                "planner",
                "--target",
                "owner/repo#12",
                "--result",
                "r",
                "--dry-run",
                "--apply"
            ]),
            "--dry-run and --apply are mutually exclusive"
        );
        assert_eq!(
            error(&["--h"]),
            "ambiguous option: --h could match --help, --host, --headings"
        );
        assert_eq!(
            error(&["--phase", "review"]),
            "argument --phase: invalid choice: 'review' (choose from 'plan', 'code')"
        );
        assert_eq!(
            error(&[
                "--role",
                "planner",
                "--target",
                "owner/repo#12",
                "--result",
                "r",
                "--kind",
                "pr:",
                "--host",
                "gitlab"
            ]),
            "argument --kind: invalid choice: 'pr:' (choose from 'issue', 'pr')"
        );
        assert_eq!(
            error(&[
                "--role",
                "planner",
                "--target",
                "owner/repo#12",
                "--result",
                "r",
                "--host",
                "gitlab"
            ]),
            "argument --host: invalid choice: 'gitlab' (choose from 'github', 'gitea')"
        );
        assert_eq!(
            error(&[
                "--role",
                "planner",
                "--phase",
                "review",
                "--target",
                "owner/repo#12",
                "--result",
                "r"
            ]),
            "argument --phase: invalid choice: 'review' (choose from 'plan', 'code')"
        );
    }

    #[test]
    fn help_is_immediate_and_exits_zero() {
        assert!(matches!(parse(&["--help"]), Ok(Action::Help)));
        assert!(matches!(parse(&["-h"]), Ok(Action::Help)));
        // argparse honours --help wherever it appears, even after other valid flags.
        assert!(matches!(
            parse(&[
                "--role",
                "planner",
                "--target",
                "owner/repo#12",
                "--result",
                "r",
                "--help"
            ]),
            Ok(Action::Help)
        ));
        assert!(HELP.starts_with("usage: crafty report"));
    }

    #[test]
    fn negative_number_values_are_accepted_like_argparse() {
        // argparse treats `-1`/`-1.5` as positional values because no option looks like a negative
        // number; `-x` is still an option and leaves --target without a value.
        let Action::Run(parsed) = parse(&["--role", "planner", "--target", "-1", "--result", "r"])
            .expect("negative number value parses")
        else {
            panic!("expected Run");
        };
        assert_eq!(parsed.target, "-1");
        assert_eq!(
            error(&["--role", "planner", "--target", "-x", "--result", "r"]),
            "argument --target: expected one argument"
        );
        let Action::Run(parsed) = parse(&[
            "--role",
            "planner",
            "--target",
            "owner/repo#12",
            "--result",
            "-1",
        ])
        .expect("negative number result path parses") else {
            panic!("expected Run");
        };
        assert_eq!(parsed.result, "-1");
    }

    #[test]
    fn repeated_options_take_the_last_value() {
        let Action::Run(parsed) = parse(&[
            "--role",
            "planner",
            "--role",
            "reviewer",
            "--phase",
            "code",
            "--target",
            "owner/repo#34",
            "--result",
            "r",
        ])
        .expect("parses") else {
            panic!("expected Run");
        };
        assert_eq!(parsed.role, Role::Reviewer);
        assert_eq!(parsed.phase, Some(Phase::Code));
    }
}
