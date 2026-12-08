//! Shell-quoting helpers for the shell-eval subcommands (`repo-context`, `gitea-env`,
//! `tea-setup`) and for the literal `gh label create` lines `provision github` replays.
//!
//! The shell-eval contract is bash's `printf '%q'`: the printed `export VAR=<quoted>` lines are
//! meant to be `eval`-ed by an agent session, so the port must quote exactly like the bash
//! baselines (`prepare-tea.sh`, `repository-context.sh`) they replace. [`bash_quote`] reproduces
//! bash's two forms, verified against a real bash by `tests/parity_session.rs`:
//!
//! - backslash form: printable characters are kept verbatim when they are in bash's plain set
//!   (`#%+-./0-9:=@A-Z_a-z~` and printable non-ASCII); every other printable character is
//!   backslash-escaped (`hello world` -> `hello\ world`, `it's` -> `it\'s`);
//! - ANSI-C form: a string containing a control character is quoted as `$'…'` with bash's C
//!   escapes (`\n`, `\t`, `\r`, `\a`, `\b`, `\v`, `\f`, `\E`, `\'`, `\\`, octal `\NNN`), because a
//!   backslash cannot make a newline safe.
//!
//! The empty string is `''`; a plain string is emitted unchanged.
//!
//! [`shell_words`] is only used for the label command lines shipped in `.github/labels.md`
//! (`gh label create "stage:backlog" --color ededed --description "…" --force`). Those lines are
//! literal by contract; the tokenizer supports quotes and backslash escapes but refuses expansions
//! (`$VAR`, `$(…)`, backticks) instead of executing them, unlike `apply-protection.sh`, which
//! `eval`s the line. That is a documented safety divergence: crafty never evaluates shell code.

/// Characters bash `printf '%q'` keeps verbatim (ASCII subset; see module docs).
fn plain_ascii(character: char) -> bool {
    character.is_ascii_alphanumeric()
        || matches!(
            character,
            '#' | '%' | '+' | '-' | '.' | '/' | ':' | '=' | '@' | '_' | '~'
        )
}

fn plain(character: char) -> bool {
    if character.is_ascii() {
        plain_ascii(character) && !character.is_ascii_control()
    } else {
        !character.is_control()
    }
}

fn ansi_escape(out: &mut String, character: char) {
    match character {
        '\\' => out.push_str("\\\\"),
        '\'' => out.push_str("\\'"),
        '\u{07}' => out.push_str("\\a"),
        '\u{08}' => out.push_str("\\b"),
        '\u{0b}' => out.push_str("\\v"),
        '\u{0c}' => out.push_str("\\f"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        '\u{1b}' => out.push_str("\\E"),
        character if character.is_ascii_control() => {
            use std::fmt::Write as _;
            let _ = write!(out, "\\{:03o}", character as u32);
        }
        character => out.push(character),
    }
}

fn ansi_c_quote(value: &str) -> String {
    let mut out = String::from("$'");
    for character in value.chars() {
        ansi_escape(&mut out, character);
    }
    out.push('\'');
    out
}

/// Bash `printf '%q'` for one string.
pub(crate) fn bash_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".to_string();
    }
    if value.chars().any(char::is_control) {
        return ansi_c_quote(value);
    }
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        if plain(character) {
            out.push(character);
        } else {
            out.push('\\');
            out.push(character);
        }
    }
    out
}

/// Split one literal shell command line into words (`shlex`-style quoting, no expansion).
///
/// Returns an error when the line uses an expansion the port refuses to evaluate, or when a quote
/// is unbalanced; `apply-protection.sh` would hand such a line to `eval`, which crafty must not do.
pub(crate) fn shell_words(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut chars = line.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\\' => match chars.next() {
                Some('\n') => {}
                Some(escaped) => {
                    current.push(escaped);
                    started = true;
                }
                None => return Err("line ends with a backslash".to_string()),
            },
            '\'' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(character) => current.push(character),
                        None => return Err("unterminated single quote".to_string()),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some('"') => current.push('"'),
                            Some('\\') => current.push('\\'),
                            Some('$') => {
                                return Err("shell expansion is not evaluated: $".to_string());
                            }
                            Some('`') => {
                                return Err("shell expansion is not evaluated: `".to_string());
                            }
                            Some('\n') => {}
                            Some(other) => {
                                current.push('\\');
                                current.push(other);
                            }
                            None => return Err("unterminated double quote".to_string()),
                        },
                        Some('$') | Some('`') => {
                            return Err("shell expansion is not evaluated: $".to_string());
                        }
                        Some(character) => current.push(character),
                        None => return Err("unterminated double quote".to_string()),
                    }
                }
            }
            '$' | '`' => {
                return Err("shell expansion is not evaluated: $".to_string());
            }
            ' ' | '\t' | '\n' if !started => {}
            ' ' | '\t' | '\n' => {
                words.push(std::mem::take(&mut current));
                started = false;
            }
            character => {
                current.push(character);
                started = true;
            }
        }
    }
    if started {
        words.push(current);
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bash_quote_matches_probed_bash_output() {
        // Every expectation below was produced by `bash -c "printf '%q' \"$1\""`.
        assert_eq!(bash_quote(""), "''");
        assert_eq!(bash_quote("hello"), "hello");
        assert_eq!(bash_quote("hello world"), "hello\\ world");
        assert_eq!(bash_quote("it's"), "it\\'s");
        assert_eq!(bash_quote("$x"), "\\$x");
        assert_eq!(bash_quote("a\\b"), "a\\\\b");
        assert_eq!(
            bash_quote("https://gitea.example.invalid"),
            "https://gitea.example.invalid"
        );
        assert_eq!(bash_quote("gitea-127.0.0.1-8000"), "gitea-127.0.0.1-8000");
        assert_eq!(bash_quote("acme/demo"), "acme/demo");
        assert_eq!(bash_quote("a:b=c@d%e+f.g-h_i~j"), "a:b=c@d%e+f.g-h_i~j");
        assert_eq!(bash_quote("a,b"), "a\\,b");
        assert_eq!(bash_quote("a!b"), "a\\!b");
        assert_eq!(bash_quote("a*b?c[d]"), "a\\*b\\?c\\[d\\]");
        assert_eq!(bash_quote("ü"), "ü");
        assert_eq!(bash_quote("a\nb"), "$'a\\nb'");
        assert_eq!(bash_quote("a\tb"), "$'a\\tb'");
        assert_eq!(bash_quote("a\rb"), "$'a\\rb'");
        assert_eq!(bash_quote("\u{01}"), "$'\\001'");
        assert_eq!(bash_quote("\u{07}"), "$'\\a'");
        assert_eq!(bash_quote("\u{1b}"), "$'\\E'");
        assert_eq!(bash_quote("\u{7f}"), "$'\\177'");
        assert_eq!(bash_quote("a'b\nc"), "$'a\\'b\\nc'");
        assert_eq!(bash_quote("ü\n"), "$'ü\\n'");
    }

    #[test]
    fn shell_words_parses_literal_label_lines() {
        assert_eq!(
            shell_words(r#"gh label create "stage:backlog" --color ededed --force"#).unwrap(),
            vec![
                "gh",
                "label",
                "create",
                "stage:backlog",
                "--color",
                "ededed",
                "--force"
            ]
        );
        assert_eq!(
            shell_words(r#"gh label create 'a b' --description "Known, not planned""#).unwrap(),
            vec![
                "gh",
                "label",
                "create",
                "a b",
                "--description",
                "Known, not planned"
            ]
        );
        assert_eq!(
            shell_words(r"gh label create a\ b").unwrap(),
            vec!["gh", "label", "create", "a b"]
        );
        assert_eq!(shell_words("   ").unwrap(), Vec::<String>::new());
        assert!(shell_words(r#"gh label create "a"$(rm -rf /)"#).is_err());
        assert!(shell_words(r#"gh label create "a"`id`"#).is_err());
        assert!(shell_words(r#"gh label create "unterminated"#).is_err());
        assert!(shell_words("gh label create 'unterminated").is_err());
        assert!(shell_words("gh label create trailing\\").is_err());
    }
}
