//! Target parsing for `crafty report`: `owner/repo#12`, an issue/PR URL, or a bare number with
//! `--repo`, plus the `--host`/`--kind` conflict rules of `agent_report.py::parse_target`.

use crate::report::json;
use crate::report::ReportError;

pub type Result<T> = std::result::Result<T, ReportError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    Github,
    Gitea,
}

impl Host {
    pub fn as_str(self) -> &'static str {
        match self {
            Host::Github => "github",
            Host::Gitea => "gitea",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Issue,
    Pr,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Issue => "issue",
            Kind::Pr => "pr",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub host: Host,
    pub repo: String,
    pub number: u64,
    pub kind: Kind,
    /// Set only when `--target` was an issue/PR URL; the role-based kind inference is skipped
    /// for URLs exactly as in the Python tool.
    pub url: Option<String>,
}

struct ParsedUrl<'a> {
    hostname: &'a str,
    repo: &'a str,
    kind: Kind,
    number: u64,
}

/// Parse the URL form: `https?://<host>/<owner>/<repo>/(issues|pull|pulls)/<digits>` with an
/// optional trailing path/query/fragment. The Python regex is `([^/]+)/([^/]+/[^/]+)/...`, i.e.
/// the repo is exactly two path segments.
fn parse_url(raw: &str) -> Option<ParsedUrl<'_>> {
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))?;
    let (hostname, path) = rest.split_once('/')?;
    if hostname.is_empty() {
        return None;
    }
    let mut segments = path.splitn(4, '/');
    let owner = segments.next()?;
    let repo_name = segments.next()?;
    let kind_word = segments.next()?;
    let tail = segments.next()?;
    if owner.is_empty() || repo_name.is_empty() {
        return None;
    }
    let kind = match kind_word {
        "issues" => Kind::Issue,
        "pull" | "pulls" => Kind::Pr,
        _ => return None,
    };
    let (number_text, trailing) = split_number(tail)?;
    if !trailing.is_empty() {
        let first = trailing.chars().next()?;
        if !matches!(first, '/' | '?' | '#') {
            return None;
        }
    }
    let number = number_text.parse::<u64>().ok()?;
    // The URL owns the whole raw string, so build the repo slug from borrowed slices.
    let repo_start = raw.len() - path.len();
    let repo_length = owner.len() + 1 + repo_name.len();
    let repo = &raw[repo_start..repo_start + repo_length];
    Some(ParsedUrl {
        hostname,
        repo,
        kind,
        number,
    })
}

/// Split the leading ASCII digits of `text` from the remainder.
fn split_number(text: &str) -> Option<(&str, &str)> {
    let digits_end = text
        .char_indices()
        .find(|(_, character)| !character.is_ascii_digit())
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    if digits_end == 0 {
        return None;
    }
    Some((&text[..digits_end], &text[digits_end..]))
}

/// Parse the `owner/repo#12` form. Python: `^([^#\s]+)#(\d+)$`.
fn parse_repo_hash(raw: &str) -> Option<(&str, u64)> {
    let (repo, number_text) = raw.rsplit_once('#')?;
    if repo.is_empty() || repo.contains('#') || repo.chars().any(json::python_isspace) {
        return None;
    }
    if number_text.is_empty()
        || !number_text
            .chars()
            .all(|character| character.is_ascii_digit())
    {
        return None;
    }
    Some((repo, number_text.parse::<u64>().ok()?))
}

fn valid_repo_slug(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return false;
    }
    owner
        .chars()
        .chain(name.chars())
        .all(|character| character.is_ascii_alphanumeric() || "_.-".contains(character))
}

pub fn parse_target(
    raw_target: &str,
    host: Option<Host>,
    repo: Option<&str>,
    kind: Option<Kind>,
) -> Result<Target> {
    let raw = json::python_strip(raw_target);
    let mut url = None;
    let mut inferred_kind = None;
    let mut inferred_repo: Option<String> = None;
    let number: Option<u64>;
    let mut hostname: Option<&str> = None;

    if let Some(parsed) = parse_url(raw) {
        hostname = Some(parsed.hostname);
        inferred_repo = Some(parsed.repo.to_string());
        inferred_kind = Some(parsed.kind);
        number = Some(parsed.number);
        url = Some(raw.to_string());
    } else if let Some((repo_slug, parsed_number)) = parse_repo_hash(raw) {
        inferred_repo = Some(repo_slug.to_string());
        number = Some(parsed_number);
    } else if !raw.is_empty() && raw.chars().all(|character| character.is_ascii_digit()) {
        number = raw.parse::<u64>().ok();
    } else {
        return Err(ReportError(format!(
            "cannot parse target: {}",
            json::py_str_repr(raw)
        )));
    }

    if let Some(repo_override) = repo {
        if let Some(inferred) = &inferred_repo {
            if inferred != repo_override {
                return Err(ReportError(format!(
                    "target repository {} conflicts with --repo {}",
                    json::py_str_repr(inferred),
                    json::py_str_repr(repo_override)
                )));
            }
        }
        inferred_repo = Some(repo_override.to_string());
    }
    let Some(repo) = inferred_repo else {
        return Err(ReportError(
            "target does not contain owner/repo; pass --repo".to_string(),
        ));
    };
    if !valid_repo_slug(&repo) {
        return Err(ReportError(format!(
            "invalid repo slug: {}",
            json::py_str_repr(&repo)
        )));
    }
    let Some(number) = number.filter(|value| *value > 0) else {
        return Err(ReportError(format!(
            "invalid issue/PR number: {}",
            json::py_str_repr(raw)
        )));
    };

    let mut host = host;
    if let (Some(url_host), Some(requested)) = (hostname, host) {
        if url_host.eq_ignore_ascii_case("github.com") && requested != Host::Github {
            return Err(ReportError(
                "github.com URL contradicts --host gitea".to_string(),
            ));
        }
    }
    if host.is_none() {
        host = Some(match hostname {
            Some(url_host) if !url_host.eq_ignore_ascii_case("github.com") => {
                return Err(ReportError(format!(
                    "cannot infer host from {}; pass --host github or --host gitea",
                    json::py_str_repr(url_host)
                )));
            }
            _ => Host::Github,
        });
    } else if let Some(url_host) = hostname {
        if host == Some(Host::Github) && !url_host.eq_ignore_ascii_case("github.com") {
            return Err(ReportError(format!(
                "URL host {} contradicts --host github",
                json::py_str_repr(url_host)
            )));
        }
        if host == Some(Host::Gitea) && url_host.eq_ignore_ascii_case("github.com") {
            return Err(ReportError(
                "github.com URL contradicts --host gitea".to_string(),
            ));
        }
    }
    let host = host.expect("host is resolved to a default above");

    let kind = match (kind, inferred_kind) {
        (None, Some(inferred)) => inferred,
        (None, None) => Kind::Issue,
        (Some(explicit), Some(inferred)) if explicit != inferred => {
            return Err(ReportError(format!(
                "target says {}, but --kind says {}",
                inferred.as_str(),
                explicit.as_str()
            )));
        }
        (Some(explicit), _) => explicit,
    };

    Ok(Target {
        host,
        repo,
        number,
        kind,
        url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(input: &str, host: Option<Host>, repo: Option<&str>, kind: Option<Kind>) -> String {
        parse_target(input, host, repo, kind)
            .expect_err("must be rejected")
            .0
    }

    #[test]
    fn parses_every_documented_target_shape() {
        let hash = parse_target("owner/repo#12", None, None, None).expect("hash form");
        assert_eq!(hash.host, Host::Github);
        assert_eq!(hash.repo, "owner/repo");
        assert_eq!(hash.number, 12);
        assert_eq!(hash.kind, Kind::Issue);
        assert_eq!(hash.url, None);

        let bare = parse_target("12", None, Some("owner/repo"), None).expect("bare number");
        assert_eq!(bare.repo, "owner/repo");
        assert_eq!(bare.number, 12);

        let issue_url =
            parse_target("https://github.com/owner/repo/issues/12", None, None, None).unwrap();
        assert_eq!(issue_url.host, Host::Github);
        assert_eq!(issue_url.repo, "owner/repo");
        assert_eq!(issue_url.kind, Kind::Issue);
        assert_eq!(
            issue_url.url.as_deref(),
            Some("https://github.com/owner/repo/issues/12")
        );

        let pr_url = parse_target("https://github.com/owner/repo/pulls/34/", None, None, None)
            .expect("pulls URL");
        assert_eq!(pr_url.kind, Kind::Pr);
        assert_eq!(pr_url.number, 34);

        let gitea = parse_target(
            "https://gitea.example.com/owner/repo/pull/7?x=1",
            Some(Host::Gitea),
            None,
            None,
        )
        .expect("gitea pr URL");
        assert_eq!(gitea.host, Host::Gitea);
        assert_eq!(gitea.kind, Kind::Pr);
        assert_eq!(gitea.number, 7);
    }

    #[test]
    fn rejects_unknown_target_shapes() {
        assert_eq!(error("bad", None, None, None), "cannot parse target: 'bad'");
        assert_eq!(
            error(" owner/repo#12x ", None, None, None),
            "cannot parse target: 'owner/repo#12x'"
        );
        assert_eq!(
            error("https://github.com/owner/repo/pull/12abc", None, None, None),
            "cannot parse target: 'https://github.com/owner/repo/pull/12abc'"
        );
        assert_eq!(
            error(
                "https://github.com/owner/repo/blob/main/x",
                None,
                None,
                None
            ),
            "cannot parse target: 'https://github.com/owner/repo/blob/main/x'"
        );
        assert_eq!(
            error("a b#1", None, None, None),
            "cannot parse target: 'a b#1'"
        );
        // A URL-shaped string with no `/issues|pull|pulls/` segment falls through to the
        // `owner/repo#N` form, which then fails repo-slug validation exactly as in Python.
        assert_eq!(
            error("https://github.com/owner/repo#12", None, None, None),
            "invalid repo slug: 'https://github.com/owner/repo'"
        );
        assert_eq!(error("#12", None, None, None), "cannot parse target: '#12'");
    }

    #[test]
    fn repo_slug_and_number_are_validated() {
        assert_eq!(
            error(
                "https://github.com/owner/repo#12",
                None,
                Some("owner/repo"),
                None
            ),
            "target repository 'https://github.com/owner/repo' conflicts with --repo 'owner/repo'"
        );
        assert_eq!(
            error("owner/repo#12", None, Some("evil/other"), None),
            "target repository 'owner/repo' conflicts with --repo 'evil/other'"
        );
        assert_eq!(
            error("12", None, None, None),
            "target does not contain owner/repo; pass --repo"
        );
        assert_eq!(
            error("owner/repo!x#12", None, None, None),
            "invalid repo slug: 'owner/repo!x'"
        );
        assert_eq!(
            error("bad repo#12", None, None, None),
            "cannot parse target: 'bad repo#12'"
        );
        assert_eq!(
            error("owner/repo#0", None, None, None),
            "invalid issue/PR number: 'owner/repo#0'"
        );
        assert_eq!(
            error("0", None, Some("owner/repo"), None),
            "invalid issue/PR number: '0'"
        );
    }

    #[test]
    fn host_inference_and_conflicts_match_python() {
        assert_eq!(
            error(
                "https://gitea.example.com/owner/repo/issues/12",
                None,
                None,
                None
            ),
            "cannot infer host from 'gitea.example.com'; pass --host github or --host gitea"
        );
        assert_eq!(
            error(
                "https://github.com/owner/repo/issues/12",
                Some(Host::Gitea),
                None,
                None
            ),
            "github.com URL contradicts --host gitea"
        );
        assert_eq!(
            error(
                "https://gitea.example.com/owner/repo/issues/12",
                Some(Host::Github),
                None,
                None
            ),
            "URL host 'gitea.example.com' contradicts --host github"
        );
        let uppercase = parse_target(
            "https://GITHUB.COM/owner/repo/issues/12",
            Some(Host::Github),
            None,
            None,
        )
        .expect("host comparison is case-insensitive");
        assert_eq!(uppercase.host, Host::Github);
        // A bare `owner/repo#N` defaults to GitHub, but must be told otherwise for Gitea.
        let gitea = parse_target("owner/repo#12", Some(Host::Gitea), None, None).unwrap();
        assert_eq!(gitea.host, Host::Gitea);
    }

    #[test]
    fn kind_inference_and_conflicts_match_python() {
        assert_eq!(
            error(
                "https://github.com/owner/repo/issues/12",
                None,
                None,
                Some(Kind::Pr)
            ),
            "target says issue, but --kind says pr"
        );
        assert_eq!(
            error(
                "https://github.com/owner/repo/pull/12",
                None,
                None,
                Some(Kind::Issue)
            ),
            "target says pr, but --kind says issue"
        );
        let explicit = parse_target("owner/repo#12", None, None, Some(Kind::Pr)).unwrap();
        assert_eq!(explicit.kind, Kind::Pr);
        let url_kind = parse_target("https://github.com/o/r/pull/1", None, None, None).unwrap();
        assert_eq!(url_kind.kind, Kind::Pr);
    }
}
