//! The small URL subset the provisioning commands need, following `urllib.parse.urlparse`.
//!
//! `provision` derives `owner/repo` from `hosting.url` exactly like `gitea_provision.py` /
//! `apply-protection.sh` (`urlparse(url).path.strip("/")`), and `host-provision` normalises a host
//! URL to `(scheme, host, port)` for credential matching and `origin_url` rendering like
//! `host_provision.py::origin_of`. Only the parts those tools read are implemented: scheme
//! detection, authority (hostname lower-cased, optional port, userinfo dropped), path, and the
//! scheme-relative cases (`gitea.example/acme/demo` has no scheme, so the whole text is the path —
//! `urlparse` does the same). Query and fragment are dropped from the path; nothing reads them.

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedUrl {
    /// Lower-cased scheme, empty when the text does not start with one.
    pub scheme: String,
    /// Lower-cased hostname, when the URL has an authority.
    pub hostname: Option<String>,
    /// Explicit port, if any.
    pub port: Option<u16>,
    /// Path component (no query/fragment).
    pub path: String,
}

fn scheme_end(text: &str) -> Option<usize> {
    let position = text.find(':')?;
    let candidate = &text[..position];
    let mut characters = candidate.chars();
    let first = characters.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let valid = characters
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.'));
    valid.then_some(position)
}

fn split_authority(authority: &str) -> (Option<String>, Option<u16>) {
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    if hostport.is_empty() {
        return (None, None);
    }
    if let Some(rest) = hostport.strip_prefix('[') {
        // IPv6 literal: [addr] or [addr]:port.
        if let Some(end) = rest.find(']') {
            let host = rest[..end].to_lowercase();
            let port = rest[end + 1..]
                .strip_prefix(':')
                .and_then(|digits| digits.parse::<u16>().ok());
            return (Some(host), port);
        }
        return (Some(hostport.to_lowercase()), None);
    }
    match hostport.rsplit_once(':') {
        Some((host, digits))
            if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) =>
        {
            (Some(host.to_lowercase()), digits.parse::<u16>().ok())
        }
        _ => (Some(hostport.to_lowercase()), None),
    }
}

/// `urllib.parse.urlparse` for the subset described in the module docs.
pub(crate) fn parse(text: &str) -> ParsedUrl {
    let mut scheme = String::new();
    let mut rest = text;
    if let Some(position) = scheme_end(text) {
        scheme = text[..position].to_lowercase();
        rest = &text[position + 1..];
    }
    let mut hostname = None;
    let mut port = None;
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let authority = &after[..end];
        let (host, explicit_port) = split_authority(authority);
        hostname = host;
        port = explicit_port;
        rest = &after[end..];
    }
    let path_end = rest.find(['?', '#']).unwrap_or(rest.len());
    ParsedUrl {
        scheme,
        hostname,
        port,
        path: rest[..path_end].to_string(),
    }
}

/// `urllib.parse.urlparse(url).path.strip("/")` split into non-empty segments.
pub(crate) fn path_segments(text: &str) -> Vec<String> {
    parse(text)
        .path
        .trim_matches('/')
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_http_urls_like_urlparse() {
        let url = parse("https://Gitea.Example.Invalid:8443/acme/demo?x=1");
        assert_eq!(url.scheme, "https");
        assert_eq!(url.hostname.as_deref(), Some("gitea.example.invalid"));
        assert_eq!(url.port, Some(8443));
        assert_eq!(url.path, "/acme/demo");

        let plain = parse("https://gitea.example.invalid/acme/demo");
        assert_eq!(plain.hostname.as_deref(), Some("gitea.example.invalid"));
        assert_eq!(plain.port, None);

        // No scheme: urlparse keeps the whole text in the path.
        let schemeless = parse("gitea.example.invalid/acme/demo");
        assert_eq!(schemeless.scheme, "");
        assert_eq!(schemeless.hostname, None);
        assert_eq!(schemeless.path, "gitea.example.invalid/acme/demo");

        let ssh = parse("ssh://git@gitea.example.invalid:2222/acme/demo");
        assert_eq!(ssh.scheme, "ssh");
        assert_eq!(ssh.hostname.as_deref(), Some("gitea.example.invalid"));
        assert_eq!(ssh.port, Some(2222));
        assert_eq!(ssh.path, "/acme/demo");

        let ipv6 = parse("http://[::1]:8080/acme/demo");
        assert_eq!(ipv6.hostname.as_deref(), Some("::1"));
        assert_eq!(ipv6.port, Some(8080));
        assert_eq!(ipv6.path, "/acme/demo");
    }

    #[test]
    fn path_segments_match_python() {
        assert_eq!(
            path_segments("https://gitea.example.invalid/acme/demo"),
            vec!["acme", "demo"]
        );
        assert_eq!(
            path_segments("https://host/git/acme/demo/"),
            vec!["git", "acme", "demo"]
        );
        assert_eq!(
            path_segments("gitea.example.invalid/acme/demo"),
            vec!["gitea.example.invalid", "acme", "demo"]
        );
        assert_eq!(path_segments("https://host/"), Vec::<String>::new());
    }
}
