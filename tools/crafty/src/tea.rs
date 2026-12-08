//! The isolated `tea` login used by every Rust-side Gitea API call.
//!
//! `tea api` authenticates with the login stored in its configuration directory; it has no
//! per-invocation token flag. The tool must use the credential it resolved (environment or owner
//! file) without printing it, without putting it on a command line, and without mutating the owner's
//! ambient `tea` login. It therefore registers a throw-away login in an isolated
//! `$XDG_CONFIG_HOME` and runs every `tea api` against that directory:
//!
//! 1. create a private temporary directory (`0700`);
//! 2. `tea logins delete crafty-admin` (ignore the failure when it does not exist);
//! 3. `GITEA_SERVER_TOKEN=<token> tea logins add --name crafty-admin --url <origin>
//!    --no-version-check` — the token reaches `tea` only through the environment variable
//!    `prepare-tea.sh` also uses;
//! 4. chmod the config file `0600` defensively, then run the API commands;
//! 5. drop the directory (and the token in it) when the command finishes.
//!
//! Divergences from the Python baseline (`host_provision.py` sends `Authorization: token …` per
//! request with `urllib`): the port goes through the host CLI as the ADR mandates, so it needs a
//! `tea` binary present, and the login registration is one extra `tea logins add` call. The
//! isolated config directory relies on `tea` honouring `$XDG_CONFIG_HOME`, which it does on Linux
//! (the runner image contract); on macOS `os.UserConfigDir` ignores it, a documented limitation —
//! the macOS path is refused rather than silently using the ambient login. No token is ever
//! printed; only `tea`'s own stderr is surfaced on failure.

use std::path::PathBuf;

use crate::host::{self, CommandOutput, RunError};

/// The throw-away login name (never printed in normal output).
const LOGIN_NAME: &str = "crafty-admin";

pub(crate) struct TeaSession {
    directory: PathBuf,
}

impl TeaSession {
    /// Register a private login for `server` with `token`, or return a printable error.
    pub(crate) fn open(server: &str, token: &str) -> Result<Self, String> {
        let origin = crate::creds::origin_url(server)
            .map_err(|message| format!("cannot use server {server}: {message}"))?;
        let directory = unique_directory()?;
        let session = TeaSession { directory };
        let environment = session.environment();
        // A stale login would shadow the new one; ignore "not found".
        let _ = host::run_command_with_env(
            &[
                "tea".to_string(),
                "logins".to_string(),
                "delete".to_string(),
                LOGIN_NAME.to_string(),
            ],
            &environment,
        );
        let mut add_environment = environment.clone();
        add_environment.push(("GITEA_SERVER_TOKEN".to_string(), token.to_string()));
        let output = host::run_command_with_env(
            &[
                "tea".to_string(),
                "logins".to_string(),
                "add".to_string(),
                "--name".to_string(),
                LOGIN_NAME.to_string(),
                "--url".to_string(),
                origin,
                "--no-version-check".to_string(),
            ],
            &add_environment,
        )
        .map_err(|error| run_error_message(&error))?;
        if output.code != 0 {
            return Err(format!(
                "tea cannot register the admin login: {}",
                last_line(&output)
            ));
        }
        session.protect_config();
        Ok(session)
    }

    fn environment(&self) -> Vec<(String, String)> {
        vec![(
            "XDG_CONFIG_HOME".to_string(),
            self.directory.display().to_string(),
        )]
    }

    /// Run one `tea` command against the isolated config directory.
    pub(crate) fn run(&self, command: &[String]) -> Result<CommandOutput, RunError> {
        host::run_command_with_env(command, &self.environment())
    }

    fn protect_config(&self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut stack = vec![self.directory.clone()];
            while let Some(directory) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&directory) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                        continue;
                    }
                    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                }
            }
        }
    }
}

impl Drop for TeaSession {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn run_error_message(error: &RunError) -> String {
    match error {
        RunError::NotFound(program) => format!("cannot run {program}: not found"),
        RunError::Spawn { program, error } => format!("cannot run {program}: {error}"),
        RunError::Timeout { program, seconds } => {
            format!("command timed out after {seconds}s: {program}")
        }
    }
}

fn last_line(output: &CommandOutput) -> String {
    host::last_output_line(&output.stdout, &output.stderr)
        .unwrap_or_else(|| format!("exit {}", output.code))
}

fn unique_directory() -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let directory = std::env::temp_dir().join(format!(
        "crafty-tea-session-{}-{counter}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("cannot create the tea config directory: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("cannot chmod the tea config directory: {error}"))?;
    }
    Ok(directory)
}
