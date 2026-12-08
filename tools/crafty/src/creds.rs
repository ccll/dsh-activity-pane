//! Owner credential resolution, ported from `crafty/scripts/host_provision.py`.
//!
//! The instance-admin token and the optional provider secret are the only owner-side inputs the
//! provisioning commands need. They are read from the environment or from owner credential files
//! under `~/.config/` — **never** from the repository, and never printed. Credential files must be
//! regular files without group/world permission bits (`chmod 600`); a file that fails the check is
//! reported and skipped, not used.
//!
//! Resolution order (identical to the Python baseline, printed in the owner fallback):
//!
//! | source | admin token | provider secret |
//! |---|---|---|
//! | explicit `--token-file` / `--api-key-file` | yes | yes |
//! | environment | `GITEA_ADMIN_TOKEN`, `CRAFTY_GITEA_ADMIN_TOKEN` | `CRAFTY_AGENT_API_KEY` |
//! | environment path | `CRAFTY_GITEA_ADMIN_TOKEN_FILE` | — |
//! | owner credential file | `~/.config/crafty/gitea-admin-token` | `~/.config/crafty/gitea-agent-api-key` |
//! | owner instance file | `~/.config/gitea/*.env` whose `GITEA_SERVER` matches the repository URL | — |
//!
//! A bare token file may hold the token alone or a `KEY=VALUE` file with `GITEA_ADMIN_TOKEN`. The
//! `*.env` form needs both `GITEA_SERVER` and `GITEA_TOKEN`, and only matches the repository's
//! `hosting.url` origin (scheme, host, port), so a credential for another instance is never used.
//!
//! Divergence: Python's `glob.glob` follows symlinks and `os.stat` follows symlinks; the Rust port
//! uses `fs::metadata` (also follows symlinks) and `fs::read_dir` sorted by file name, which is the
//! same order `sorted(glob(...))` produces for a flat directory.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::cli::{env_value, Env};
use crate::pyjson::{py_str_repr, python_os_error};
use crate::urls;

pub(crate) const DEFAULT_ADMIN_TOKEN_FILE: [&str; 3] = [".config", "crafty", "gitea-admin-token"];
pub(crate) const DEFAULT_API_KEY_FILE: [&str; 3] = [".config", "crafty", "gitea-agent-api-key"];
pub(crate) const DEFAULT_GITEA_DIR: [&str; 2] = [".config", "gitea"];

/// The documented credential sources, printed in the owner fallback (verbatim from the baseline).
pub(crate) const ADMIN_SOURCES: &str = concat!(
    "    --admin-token-file PATH\n",
    "    GITEA_ADMIN_TOKEN or CRAFTY_GITEA_ADMIN_TOKEN (environment)\n",
    "    CRAFTY_GITEA_ADMIN_TOKEN_FILE (environment, a path)\n",
    "    ~/.config/crafty/gitea-admin-token\n",
    "    ~/.config/gitea/*.env whose GITEA_SERVER matches the repository URL",
);

/// A normalised host origin used for credential matching (`(scheme, host, port)` in the baseline).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Origin {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

impl Origin {
    pub(crate) fn default_port(&self) -> u16 {
        if self.scheme == "https" {
            443
        } else {
            80
        }
    }
}

/// `host_provision.py::origin_of`: normalise a host URL for credential matching.
pub(crate) fn origin_of(url: &str) -> Result<Origin, String> {
    let text = crate::pyjson::python_strip(url);
    if text.is_empty() {
        return Err("hosting.url is empty".to_string());
    }
    let text = if text.contains("://") {
        text.to_string()
    } else {
        format!("https://{text}")
    };
    let parsed = urls::parse(&text);
    let Some(host) = parsed.hostname.clone() else {
        return Err(format!("cannot parse host from {}", py_str_repr(url)));
    };
    let scheme = if parsed.scheme.is_empty() {
        "https".to_string()
    } else {
        parsed.scheme.to_lowercase()
    };
    let port = parsed
        .port
        .unwrap_or(if scheme == "https" { 443 } else { 80 });
    Ok(Origin { scheme, host, port })
}

/// `host_provision.py::origin_url`: `scheme://host[:port]`, default port dropped.
pub(crate) fn origin_url(url: &str) -> Result<String, String> {
    let origin = origin_of(url)?;
    if origin.port == origin.default_port() {
        Ok(format!("{}://{}", origin.scheme, origin.host))
    } else {
        Ok(format!(
            "{}://{}:{}",
            origin.scheme, origin.host, origin.port
        ))
    }
}

/// `os.path.relpath(arguments)` rendered home-relative so reports never carry an absolute home path.
pub(crate) fn display_path(path: &Path, home: &Path) -> String {
    let absolute =
        |value: &Path| std::path::absolute(value).unwrap_or_else(|_| value.to_path_buf());
    let path_absolute = absolute(path);
    let home_absolute = absolute(home);
    match path_absolute.strip_prefix(&home_absolute) {
        Ok(relative) => {
            if relative.as_os_str().is_empty() {
                // os.path.relpath(path, path) is "." and os.path.join("~", ".") is "~/.".
                "~/.".to_string()
            } else {
                format!("~/{}", relative.display())
            }
        }
        Err(_) => path.display().to_string(),
    }
}

#[cfg(unix)]
fn mode_bits(metadata: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o7777
}

#[cfg(not(unix))]
fn mode_bits(_metadata: &std::fs::Metadata) -> u32 {
    0
}

/// A credential file must be a regular file without group/world read bits.
pub(crate) fn require_private(path: &Path) -> Result<(), String> {
    let display = path.display().to_string();
    let metadata = std::fs::metadata(path).map_err(|error| {
        format!(
            "cannot read credential file {display}: {}",
            python_os_error(&error, &display)
        )
    })?;
    if !metadata.is_file() {
        return Err(format!("credential file {display} is not a regular file"));
    }
    if mode_bits(&metadata) & 0o077 != 0 {
        return Err(format!(
            "credential file {display} is group/world readable; chmod 600 it"
        ));
    }
    Ok(())
}

fn read_text_private(path: &Path) -> Result<String, String> {
    require_private(path)?;
    let display = path.display().to_string();
    std::fs::read_to_string(path).map_err(|error| {
        format!(
            "cannot read credential file {display}: {}",
            python_os_error(&error, &display)
        )
    })
}

/// Parse `KEY=VALUE` lines from an owner instance file (`~/.config/gitea/*.env`).
pub(crate) fn read_env_file(path: &Path) -> Result<BTreeMap<String, String>, String> {
    let text = read_text_private(path)?;
    let mut values = BTreeMap::new();
    for raw_line in text.lines() {
        let mut line = crate::pyjson::python_strip(raw_line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("export ") {
            line = rest;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let mut value = crate::pyjson::python_strip(value).to_string();
        let characters: Vec<char> = value.chars().collect();
        if characters.len() >= 2
            && characters[0] == characters[characters.len() - 1]
            && matches!(characters[0], '"' | '\'')
        {
            value = characters[1..characters.len() - 1].iter().collect();
        }
        values.insert(crate::pyjson::python_strip(key).to_string(), value);
    }
    Ok(values)
}

/// Read a token file: a `KEY=VALUE` file with `GITEA_ADMIN_TOKEN`, else the whole stripped text.
pub(crate) fn read_token_file(path: &Path) -> Result<String, String> {
    let text = read_text_private(path)?;
    let mut values = BTreeMap::new();
    for raw_line in text.lines() {
        let line = crate::pyjson::python_strip(raw_line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        values.insert(
            crate::pyjson::python_strip(key).to_string(),
            crate::pyjson::python_strip(value)
                .trim_matches(|character| character == '"' || character == '\'')
                .to_string(),
        );
    }
    let mut token = values.get("GITEA_ADMIN_TOKEN").cloned().unwrap_or_default();
    if token.is_empty() {
        token = crate::pyjson::python_strip(&text).to_string();
    }
    if token.is_empty() || token.contains('\n') {
        return Err(format!(
            "credential file {} does not contain a single token",
            path.display()
        ));
    }
    Ok(token)
}

/// Credential resolution result: the value, a human source label, and the non-fatal errors of
/// sources that were rejected on the way.
#[derive(Debug, Default, Clone)]
pub(crate) struct Resolved {
    pub value: Option<String>,
    pub source: Option<String>,
    pub errors: Vec<String>,
}

/// `host_provision.py::resolve_admin_token`; never prints the token.
pub(crate) fn resolve_admin_token(
    config: &Value,
    env: &Env,
    home: &Path,
    explicit_file: Option<&str>,
) -> Result<Resolved, String> {
    let mut resolved = Resolved::default();
    let wanted = origin_of(&crate::cli::config_string(
        config.get("hosting").and_then(|hosting| hosting.get("url")),
    ))?;
    if let Some(explicit) = explicit_file {
        let path = Path::new(explicit);
        match read_token_file(path) {
            Ok(token) => {
                resolved.value = Some(token);
                resolved.source = Some(format!("token file {}", display_path(path, home)));
                return Ok(resolved);
            }
            Err(message) => resolved.errors.push(message),
        }
    }
    for name in ["GITEA_ADMIN_TOKEN", "CRAFTY_GITEA_ADMIN_TOKEN"] {
        if let Some(value) = env_value(env, name)
            .map(crate::pyjson::python_strip)
            .filter(|value| !value.is_empty())
        {
            resolved.value = Some(value.to_string());
            resolved.source = Some(format!("environment {name}"));
            return Ok(resolved);
        }
    }
    if let Some(configured) = env_value(env, "CRAFTY_GITEA_ADMIN_TOKEN_FILE")
        .map(crate::pyjson::python_strip)
        .filter(|value| !value.is_empty())
    {
        let path = Path::new(configured);
        match read_token_file(path) {
            Ok(token) => {
                resolved.value = Some(token);
                resolved.source = Some(format!("token file {}", display_path(path, home)));
                return Ok(resolved);
            }
            Err(message) => resolved.errors.push(message),
        }
    }
    let default_file = home
        .join(DEFAULT_ADMIN_TOKEN_FILE[0])
        .join(DEFAULT_ADMIN_TOKEN_FILE[1])
        .join(DEFAULT_ADMIN_TOKEN_FILE[2]);
    if default_file.exists() {
        match read_token_file(&default_file) {
            Ok(token) => {
                resolved.value = Some(token);
                resolved.source = Some(format!(
                    "owner credential file {}",
                    display_path(&default_file, home)
                ));
                return Ok(resolved);
            }
            Err(message) => resolved.errors.push(message),
        }
    }
    for path in sorted_env_files(home) {
        let values = match read_env_file(&path) {
            Ok(values) => values,
            Err(message) => {
                resolved.errors.push(message);
                continue;
            }
        };
        let token = values
            .get("GITEA_TOKEN")
            .map(|value| crate::pyjson::python_strip(value).to_string())
            .unwrap_or_default();
        let server = values.get("GITEA_SERVER").cloned().unwrap_or_default();
        if token.is_empty() || server.is_empty() {
            continue;
        }
        match origin_of(&server) {
            Ok(origin) if origin == wanted => {
                resolved.value = Some(token);
                resolved.source = Some(format!(
                    "owner credential file {}",
                    display_path(&path, home)
                ));
                return Ok(resolved);
            }
            _ => continue,
        }
    }
    Ok(resolved)
}

/// `~/.config/gitea/*.env`, sorted, hidden files excluded like Python's `glob`.
fn sorted_env_files(home: &Path) -> Vec<PathBuf> {
    let directory = home.join(DEFAULT_GITEA_DIR[0]).join(DEFAULT_GITEA_DIR[1]);
    let Ok(entries) = std::fs::read_dir(&directory) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| {
                    let name = name.to_string_lossy();
                    !name.starts_with('.') && name.ends_with(".env")
                })
                .unwrap_or(false)
        })
        .collect();
    paths.sort();
    paths
}

/// `host_provision.py::resolve_api_key`; the provider secret is optional.
pub(crate) fn resolve_api_key(env: &Env, home: &Path, explicit_file: Option<&str>) -> Resolved {
    let mut resolved = Resolved::default();
    if let Some(explicit) = explicit_file {
        let path = Path::new(explicit);
        match read_token_file(path) {
            Ok(token) => {
                resolved.value = Some(token);
                resolved.source = Some(format!("token file {}", display_path(path, home)));
                return resolved;
            }
            Err(message) => resolved.errors.push(message),
        }
    }
    if let Some(value) = env_value(env, "CRAFTY_AGENT_API_KEY")
        .map(crate::pyjson::python_strip)
        .filter(|value| !value.is_empty())
    {
        resolved.value = Some(value.to_string());
        resolved.source = Some("environment CRAFTY_AGENT_API_KEY".to_string());
        return resolved;
    }
    let default_file = home
        .join(DEFAULT_API_KEY_FILE[0])
        .join(DEFAULT_API_KEY_FILE[1])
        .join(DEFAULT_API_KEY_FILE[2]);
    if default_file.exists() {
        match read_token_file(&default_file) {
            Ok(token) => {
                resolved.value = Some(token);
                resolved.source = Some(format!(
                    "owner credential file {}",
                    display_path(&default_file, home)
                ));
            }
            Err(message) => resolved.errors.push(message),
        }
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_home(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
        let home = std::env::temp_dir().join(format!(
            "crafty-creds-{label}-{}-{counter}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&home).expect("create home");
        home
    }

    fn secret(path: &Path, content: &str) {
        fs::write(path, content).expect("write credential");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).expect("chmod 600");
        }
    }

    fn config(url: &str) -> Value {
        serde_json::json!({"hosting": {"url": url}})
    }

    #[test]
    fn origin_helpers_match_python() {
        assert_eq!(
            origin_of("https://Gitea.Example.Invalid:443/acme/demo").unwrap(),
            Origin {
                scheme: "https".to_string(),
                host: "gitea.example.invalid".to_string(),
                port: 443
            }
        );
        assert_eq!(
            origin_url("https://gitea.example.invalid/acme/demo").unwrap(),
            "https://gitea.example.invalid"
        );
        assert_eq!(
            origin_url("http://gitea.example.invalid:8080/acme/demo").unwrap(),
            "http://gitea.example.invalid:8080"
        );
        assert_eq!(
            origin_of("gitea.example.invalid/acme/demo").unwrap().host,
            "gitea.example.invalid"
        );
        assert_eq!(origin_of("").unwrap_err(), "hosting.url is empty");
        assert_eq!(
            origin_of("https:///acme/demo").unwrap_err(),
            "cannot parse host from 'https:///acme/demo'"
        );
    }

    #[test]
    fn credential_files_require_private_mode() {
        let home = temp_home("private");
        let bare = home.join("token");
        secret(&bare, "ADMIN\n");
        assert_eq!(read_token_file(&bare).unwrap(), "ADMIN");
        let keyed = home.join("keyed");
        secret(&keyed, "GITEA_ADMIN_TOKEN=KEYED\n");
        assert_eq!(read_token_file(&keyed).unwrap(), "KEYED");
        let loose = home.join("loose");
        fs::write(&loose, "LOOSE\n").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&loose, fs::Permissions::from_mode(0o644)).expect("chmod 644");
            assert!(require_private(&loose)
                .unwrap_err()
                .contains("group/world readable; chmod 600 it"));
        }
        let missing = home.join("missing");
        assert!(require_private(&missing)
            .unwrap_err()
            .starts_with("cannot read credential file "));
        let multi = home.join("multi");
        secret(&multi, "ONE\nTWO\n");
        assert_eq!(
            read_token_file(&multi).unwrap_err(),
            format!(
                "credential file {} does not contain a single token",
                multi.display()
            )
        );
        fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn env_file_parsing_matches_python() {
        let home = temp_home("envfile");
        let path = home.join("instance.env");
        secret(
            &path,
            "# comment\nexport GITEA_SERVER=https://gitea.example.invalid\nGITEA_TOKEN = \"BODY\" \nnot-a-line\n",
        );
        let values = read_env_file(&path).unwrap();
        assert_eq!(
            values.get("GITEA_SERVER").map(String::as_str),
            Some("https://gitea.example.invalid")
        );
        assert_eq!(values.get("GITEA_TOKEN").map(String::as_str), Some("BODY"));
        assert_eq!(values.len(), 2);
        fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn resolution_order_and_errors_match_python() {
        let home = temp_home("order");
        let root = temp_home("order-work");
        let config_value = config("https://gitea.example.invalid/acme/demo");

        let gitea_dir = home.join(".config").join("gitea");
        fs::create_dir_all(&gitea_dir).expect("create gitea dir");
        let matched = gitea_dir.join("instance.env");
        secret(
            &matched,
            "GITEA_SERVER=https://gitea.example.invalid\nGITEA_TOKEN=DISCOVERED\n",
        );
        let other = gitea_dir.join("other.env");
        secret(
            &other,
            "GITEA_SERVER=https://other.example.invalid\nGITEA_TOKEN=WRONG\n",
        );
        let loose = gitea_dir.join("loose.env");
        fs::write(&loose, "GITEA_TOKEN=BODY\n").expect("write loose");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&loose, fs::Permissions::from_mode(0o644)).expect("chmod");
        }

        let env = Env::new();
        let resolved = resolve_admin_token(&config_value, &env, &home, None).unwrap();
        assert_eq!(resolved.value.as_deref(), Some("DISCOVERED"));
        assert_eq!(
            resolved.source.as_deref(),
            Some("owner credential file ~/.config/gitea/instance.env")
        );
        assert_eq!(resolved.errors.len(), 0);

        // A loose file is reported (and skipped) when it is the only candidate for the origin.
        let loose_home = temp_home("loose-home");
        let loose_dir = loose_home.join(".config").join("gitea");
        fs::create_dir_all(&loose_dir).expect("create loose dir");
        fs::write(loose_dir.join("loose.env"), "GITEA_TOKEN=BODY\n").expect("write loose");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                loose_dir.join("loose.env"),
                fs::Permissions::from_mode(0o644),
            )
            .expect("chmod");
        }
        let resolved = resolve_admin_token(&config_value, &Env::new(), &loose_home, None).unwrap();
        assert_eq!(resolved.value, None);
        assert_eq!(resolved.errors.len(), 1);
        assert!(resolved.errors[0].contains("chmod 600"));
        fs::remove_dir_all(&loose_home).ok();

        let mut with_env = Env::new();
        with_env.insert("GITEA_ADMIN_TOKEN".to_string(), "ENV".to_string());
        let resolved = resolve_admin_token(&config_value, &with_env, &home, None).unwrap();
        assert_eq!(resolved.value.as_deref(), Some("ENV"));
        assert_eq!(
            resolved.source.as_deref(),
            Some("environment GITEA_ADMIN_TOKEN")
        );

        let dedicated = home
            .join(".config")
            .join("crafty")
            .join("gitea-admin-token");
        fs::create_dir_all(dedicated.parent().expect("parent")).expect("create crafty dir");
        secret(&dedicated, "DEDICATED\n");
        let resolved = resolve_admin_token(&config_value, &Env::new(), &home, None).unwrap();
        assert_eq!(resolved.value.as_deref(), Some("DEDICATED"));

        let explicit = root.join("explicit");
        secret(&explicit, "EXPLICIT\n");
        let resolved = resolve_admin_token(
            &config_value,
            &with_env,
            &home,
            Some(&explicit.display().to_string()),
        )
        .unwrap();
        assert_eq!(resolved.value.as_deref(), Some("EXPLICIT"));
        assert_eq!(
            resolved.source.as_deref(),
            Some(format!("token file {}", explicit.display()).as_str())
        );

        let api_key = resolve_api_key(&Env::new(), &home, None);
        assert_eq!(api_key.value, None);
        let mut with_key = Env::new();
        with_key.insert("CRAFTY_AGENT_API_KEY".to_string(), "KEY".to_string());
        let api_key = resolve_api_key(&with_key, &home, None);
        assert_eq!(api_key.value.as_deref(), Some("KEY"));
        assert_eq!(
            api_key.source.as_deref(),
            Some("environment CRAFTY_AGENT_API_KEY")
        );
        fs::remove_dir_all(&home).ok();
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn unmatched_origin_finds_no_credential() {
        let home = temp_home("unmatched");
        let values = config("https://nowhere.example.invalid/acme/demo");
        let gitea_dir = home.join(".config").join("gitea");
        fs::create_dir_all(&gitea_dir).expect("create");
        secret(
            &gitea_dir.join("other.env"),
            "GITEA_SERVER=https://other.example.invalid\nGITEA_TOKEN=WRONG\n",
        );
        let resolved = resolve_admin_token(&values, &Env::new(), &home, None).unwrap();
        assert_eq!(resolved.value, None);
        assert!(resolved.errors.is_empty());
        fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn display_path_is_home_relative() {
        let home = Path::new("/home/user");
        assert_eq!(
            display_path(Path::new("/home/user/.config/crafty/token"), home),
            "~/.config/crafty/token"
        );
        assert_eq!(display_path(Path::new("/home/user"), home), "~/.");
        assert_eq!(
            display_path(Path::new("/home/user2/token"), home),
            "/home/user2/token"
        );
    }
}
