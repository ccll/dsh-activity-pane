//! PR declaration checks for `crafty check pr`.
//!
//! This is the CLI mode's rule set and the `--self-test` helper: same acceptance rules and message
//! wording as Python's `pr_check`, including the configured `pr_rules` lines/guards.

use std::path::Path;

use serde_json::Value;

use crate::check::config::docs_paths;
use crate::check::text::{normpath, read_text, repo_path};
use crate::check::Report;

/// Python `PR_NOISE.sub("", body)`.
fn remove_comments(body: &str) -> String {
    strip_spans(body, "<!--", "-->")
}

/// Python `PR_FENCE.sub("", text)`.
fn remove_fences(text: &str) -> String {
    strip_spans(text, "```", "```")
}

/// Remove every non-overlapping `open .. close` span (the Python `re.sub` with DOTALL, lazy).
fn strip_spans(text: &str, open: &str, close: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(offset) = text[cursor..].find(open) {
        let absolute = cursor + offset;
        out.push_str(&text[cursor..absolute]);
        let search_start = absolute + open.len();
        match text[search_start..].find(close) {
            Some(end) => cursor = search_start + end + close.len(),
            None => {
                // Python's `re.sub` leaves an unterminated opener untouched.
                cursor = absolute;
                break;
            }
        }
    }
    out.push_str(&text[cursor..]);
    out
}

/// Python `pr_rules(cfg)`.
fn pr_rules(cfg: Option<&Value>) -> (Vec<String>, Vec<Value>) {
    let Some(rules) = cfg
        .and_then(|value| value.as_object())
        .and_then(|object| object.get("pr_rules"))
        .and_then(|value| value.as_object())
    else {
        return (Vec::new(), Vec::new());
    };
    let required: Vec<String> = match rules.get("required") {
        Some(Value::Array(items)) => items.iter().map(crate::pyjson::py_str).collect(),
        _ => Vec::new(),
    };
    let guards: Vec<Value> = match rules.get("guards") {
        Some(Value::Array(items)) => items
            .iter()
            .filter(|item| {
                item.as_object().is_some_and(|object| {
                    object.get("line").is_some_and(crate::check::text::truthy)
                })
            })
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    (required, guards)
}

/// Python `str.strip()` whitespace predicate.
fn python_ws(character: char) -> bool {
    crate::pyjson::python_isspace(character)
}

/// Skip Python `\s*` from `index`; it may cross newlines, exactly like the Python patterns.
fn skip_whitespace(text: &str, mut index: usize) -> usize {
    while let Some(character) = text.get(index..).and_then(|rest| rest.chars().next()) {
        if !python_ws(character) {
            break;
        }
        index += character.len_utf8();
    }
    index
}

/// Positions where Python's `(?m)^` can match: start of text and after every `\n`.
fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (index, character) in text.char_indices() {
        if character == '\n' {
            starts.push(index + 1);
        }
    }
    starts
}

fn match_ignore_case(text: &str, index: usize, prefix: &str) -> Option<usize> {
    let head = text.get(index..)?.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(index + prefix.len())
    } else {
        None
    }
}

/// Python `(?im)^\s*(?:[-*]\s*)?<label>\s*:\s*(.+)$$` (or `(.*)`) search.
///
/// `\s*` crosses newlines in Python, so a label may sit on a later line and the captured value may
/// begin on the line after the colon; the assertion instance reproduces that rather than parsing
/// line by line.
fn search_field(text: &str, label: &str, require_nonempty: bool) -> Option<String> {
    for start in line_starts(text) {
        let mut index = skip_whitespace(text, start);
        if let Some(character) = text[index..].chars().next() {
            if character == '-' || character == '*' {
                index = skip_whitespace(text, index + character.len_utf8());
            }
        }
        let Some(after_label) = match_ignore_case(text, index, label) else {
            continue;
        };
        index = skip_whitespace(text, after_label);
        if !text[index..].starts_with(':') {
            continue;
        }
        index = skip_whitespace(text, index + 1);
        // `(.*)$`/`(.+)$`: the capture itself never crosses a newline; `$` sits before it or at EOF.
        let end = text[index..]
            .find('\n')
            .map_or(text.len(), |offset| index + offset);
        if require_nonempty && index == end {
            continue;
        }
        return Some(text[index..end].to_string());
    }
    None
}

/// Python `pr_line(text, label)`.
fn pr_line(text: &str, label: &str) -> Option<String> {
    let label = label.trim_end_matches(':').trim();
    search_field(text, label, false).map(|value| value.trim().to_string())
}

/// A configured `pr_rules.required` line: present and not empty/whitespace.
fn pr_required_line(text: &str, label: &str) -> Option<String> {
    search_field(text, label.trim_end_matches(':').trim(), true)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The configured spec tree, falling back to `docs/spec` when it is unset or explicitly empty
/// (contract item 27: an empty value disables the tree checks, but `Spec change: yes` still needs a
/// repository-relative spec path).
fn spec_tree(cfg: Option<&Value>) -> String {
    let tree = docs_paths(cfg).spec_tree;
    let tree = if tree.trim().is_empty() {
        "docs/spec".to_string()
    } else {
        tree.trim().to_string()
    };
    let normalized = normpath(repo_path(&tree));
    normalized.trim_end_matches('/').to_string()
}

/// Reject absolute paths, `~` home paths and `..` components before the filesystem is touched.
fn is_repo_relative(value: &str) -> bool {
    !crate::check::text::is_absolute(value)
        && !value.starts_with('~')
        && !value.split('/').any(|part| part == "..")
}

/// Strip a machine-read declaration label from one body line (bullet tolerant, case-insensitive).
fn strip_body_label<'a>(line: &'a str, label: &str) -> Option<&'a str> {
    let mut text = line.trim_start();
    if let Some(rest) = text.strip_prefix("- ").or_else(|| text.strip_prefix("* ")) {
        text = rest.trim_start();
    }
    let lowered = text.to_ascii_lowercase();
    if lowered.starts_with(&label.to_ascii_lowercase()) {
        Some(&text[label.len()..])
    } else {
        None
    }
}

/// Machine-read `Re-vendor:` declaration for a refresh that re-copies a `generated_paths` tree.
///
/// `Re-vendor: .agents/skills/gitea/` (comma-separated prefixes allowed) exempts changed files under
/// the named generated tree from the hand-edit ban: a `/crafty` refresh re-copies that tree from its
/// source instead of authoring it. The declared prefix must lie inside a configured
/// `generated_paths` entry, so a declaration cannot exempt arbitrary files.
fn re_vendor_prefixes(text: &str) -> Vec<String> {
    let mut prefixes = Vec::new();
    for line in text.lines() {
        let Some(value) = strip_body_label(line, "Re-vendor:") else {
            continue;
        };
        for item in value.split(',') {
            let item = item.trim().trim_matches('`').trim().trim_end_matches('/');
            if !item.is_empty() {
                prefixes.push(item.to_string());
            }
        }
    }
    prefixes
}

/// Python `STATUS_CHANGED_RE`/`parse_changed_entries`.
fn parse_changed_entries(changed: &[String]) -> Vec<(Option<String>, String)> {
    let mut entries = Vec::new();
    for raw in changed {
        let item = raw.trim_end_matches('\n');
        let bytes = item.as_bytes();
        let mut status_length = 0;
        if bytes.first().is_some_and(|byte| byte.is_ascii_uppercase()) {
            status_length = 1;
            while bytes.get(status_length).is_some_and(u8::is_ascii_digit) {
                status_length += 1;
            }
        }
        if status_length > 0
            && bytes.get(status_length) == Some(&b'\t')
            && item.len() > status_length + 1
        {
            let status = item[..status_length].to_string();
            let path = item[status_length + 1..]
                .split('\t')
                .next_back()
                .unwrap_or("")
                .to_string();
            entries.push((Some(status), path));
        } else {
            entries.push((None, item.to_string()));
        }
    }
    entries
}

/// Python `pr_check(body, cfg=None, changed=None, root=".")`.
pub(crate) fn pr_check(
    body: &str,
    cfg: Option<&Value>,
    changed: Option<&[String]>,
    root: &Path,
) -> Report {
    let mut report = Report::new();
    let entries = parse_changed_entries(changed.unwrap_or(&[]));
    let paths: Vec<String> = entries.iter().map(|(_, path)| path.clone()).collect();
    let text = remove_fences(&remove_comments(body));
    let (required, guards) = pr_rules(cfg);
    let closes = has_reference_line(&text);
    let no_issue = has_no_issue_line(&text);
    if !closes && !no_issue {
        report.error(
            "PR body",
            "missing a reference line: write `Fixes #<n>` (or `Refs #<n>`, or `No issue`)",
        );
    }
    let spec = search_field(&text, "Spec change", true);
    match spec {
        None => report.error(
            "PR body",
            "missing `Spec change:` line: write `Spec change: no` or `Spec change: yes — docs/spec/<path>`",
        ),
        Some(captured) => {
            let value = captured.trim().trim_matches('*').trim().to_string();
            if !is_no_value(&value) {
                match yes_capture(&value, &['—', '–', '-', ':']) {
                    None => report.error(
                        "PR body",
                        format!(
                            "`Spec change:` value {} is not `no` or `yes — docs/spec/<path>`",
                            crate::pyjson::py_str_repr(&value)
                        ),
                    ),
                    Some(cited) => {
                        let cited = cited.trim().trim_matches('`').trim().to_string();
                        let tree = spec_tree(cfg);
                        let normalized = normpath(repo_path(&cited));
                        if !is_repo_relative(&cited) {
                            report.error(
                                "PR body",
                                format!(
                                    "`Spec change: yes` cites {}, which must be a repo-relative path under {} (no absolute path, `~` or `..`)",
                                    crate::pyjson::py_str_repr(&cited),
                                    crate::pyjson::py_str_repr(&tree)
                                ),
                            );
                        } else if !normalized.starts_with(&format!("{tree}/")) {
                            report.error(
                                "PR body",
                                format!(
                                    "`Spec change: yes` cites {}, which is not under the configured spec tree {}",
                                    crate::pyjson::py_str_repr(&cited),
                                    crate::pyjson::py_str_repr(&tree)
                                ),
                            );
                        } else if !root.join(&cited).exists() {
                            report.error(
                                "PR body",
                                format!(
                                    "`Spec change: yes` cites {}, which does not exist",
                                    crate::pyjson::py_str_repr(&cited)
                                ),
                            );
                        } else if changed.is_some() {
                            let normalized: std::collections::BTreeSet<String> =
                                paths.iter().map(|path| normpath(repo_path(path))).collect();
                            if !normalized.contains(&normpath(repo_path(&cited))) {
                                report.error(
                                    "PR body",
                                    format!(
                                        "`Spec change: yes` cites {}, but this PR does not change it: update the spec in the same PR",
                                        crate::pyjson::py_str_repr(&cited)
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    match search_field(&text, "Evidence", true) {
        None => report.error(
            "PR body",
            "missing `Evidence:` line: write the command you ran or what you observed",
        ),
        Some(captured) => {
            let value = captured.trim().to_string();
            if value.is_empty() || is_placeholder(&value) {
                report.error(
                    "PR body",
                    "`Evidence:` is empty or a placeholder: record the command and its result",
                );
            }
        }
    }
    if let Some(spec_line) = pr_line(&text, "Spec:") {
        let value = spec_line.trim().trim_matches('`').trim().to_string();
        if !value.eq_ignore_ascii_case("none") && !is_requirement_id(&value) {
            report.error(
                "PR body",
                format!(
                    "`Spec:` is {}; write `Spec: R-014` or `Spec: none`",
                    crate::pyjson::py_str_repr(&value)
                ),
            );
        } else if !value.eq_ignore_ascii_case("none") && root.join("docs/spec/product.md").exists()
        {
            let product = read_text(&root.join("docs/spec/product.md")).unwrap_or_default();
            if !product.contains(&value) {
                report.error(
                    "PR body",
                    format!("`Spec: {value}` is not a requirement in docs/spec/product.md"),
                );
            }
        }
    }
    if let Some(gate) = pr_line(&text, "Gate change") {
        let lowered = gate.trim().to_lowercase();
        if lowered != "yes" && lowered != "no" {
            report.error(
                "PR body",
                format!(
                    "`Gate change:` is {}; write `Gate change: yes` or `Gate change: no`",
                    crate::pyjson::py_str_repr(gate.trim())
                ),
            );
        }
    }
    if let Some(default) = pr_line(&text, "Changes a default") {
        let value = default.trim().trim_matches('`').trim().to_string();
        if !is_no_default(&value) {
            match yes_capture_default(&value) {
                None => report.error(
                    "PR body",
                    format!(
                        "`Changes a default:` is {}; write `no` or `yes — <what>, old behaviour kept behind <setting>`",
                        crate::pyjson::py_str_repr(&value)
                    ),
                ),
                Some(rest) => {
                    let rest = rest.trim();
                    if !contains_ci(rest, "old behaviour kept behind")
                        && !contains_ci(rest, "old behavior kept behind")
                        && !contains_ci(rest, "approved by the owner")
                    {
                        report.error(
                            "PR body",
                            "`Changes a default: yes` must say `old behaviour kept behind <setting>` or `approved by the owner`",
                        );
                    }
                }
            }
        }
    }
    let generated: Vec<String> = crate::check::config::iter_values(
        cfg.and_then(|value| value.as_object())
            .and_then(|object| object.get("generated_paths")),
    )
    .iter()
    .map(crate::pyjson::py_str)
    .collect();
    if !generated.is_empty() && changed.is_some() {
        let re_vendor = re_vendor_prefixes(&text);
        let declared_tree = |declared: &str| {
            generated.iter().any(|prefix| {
                let prefix = prefix.trim_end_matches('/');
                declared == prefix || declared.starts_with(&format!("{prefix}/"))
            })
        };
        let re_vendor_covers = |path: &str| {
            re_vendor.iter().any(|declared| {
                declared_tree(declared)
                    && (path == declared.as_str() || path.starts_with(&format!("{declared}/")))
            })
        };
        let mut edited: Vec<String> = Vec::new();
        for raw in changed.unwrap_or(&[]) {
            let parts: Vec<&str> = raw.trim_end_matches('\n').split('\t').collect();
            let status = if parts.len() > 1 && is_changed_status(parts[0]) {
                Some(parts[0])
            } else {
                None
            };
            let paths: Vec<&str> = if status.is_some() {
                parts[1..].to_vec()
            } else {
                vec![parts[0]]
            };
            if paths
                .iter()
                .any(|path| generated.iter().any(|prefix| path.starts_with(prefix)))
                && status != Some("A")
            {
                let last = paths.last().copied().unwrap_or("");
                if !re_vendor_covers(last) {
                    edited.push(last.to_string());
                }
            }
        }
        if let Some(first) = edited.first() {
            report.error(
                "PR body",
                format!(
                    "{first} is generated: regenerate it from its source instead of editing it by hand \
                     (a /crafty refresh that re-copies the tree declares `Re-vendor: <generated path>`)"
                ),
            );
        }
    }
    for label in &required {
        if pr_required_line(&text, label).is_none() {
            report.error(
                "PR body",
                format!("missing `{label}` line (configured in .crafty.json pr_rules.required)"),
            );
        }
    }
    for guard in &guards {
        let patterns: Vec<String> = match guard.get("changed") {
            Some(Value::Array(items)) => items.iter().map(crate::pyjson::py_str).collect(),
            _ => Vec::new(),
        };
        let hit: Vec<&String> = paths
            .iter()
            .filter(|path| patterns.iter().any(|prefix| path.starts_with(prefix)))
            .collect();
        let Some(first) = hit.first() else {
            continue;
        };
        let label = guard
            .get("line")
            .map(crate::pyjson::py_str)
            .unwrap_or_default();
        let Some(value) = pr_line(&text, &label) else {
            report.error(
                "PR body",
                format!("`{label}` line is required because this PR changes {first}"),
            );
            continue;
        };
        let allowed: Vec<String> = match guard.get("values") {
            Some(Value::Array(items)) => items
                .iter()
                .map(|value| crate::pyjson::py_str(value).to_lowercase())
                .collect(),
            _ => Vec::new(),
        };
        if !allowed.is_empty() && !allowed.contains(&value.trim().to_lowercase()) {
            report.error(
                "PR body",
                format!(
                    "`{label}` is {}; allowed values: {}",
                    crate::pyjson::py_str_repr(value.trim()),
                    allowed.join(", ")
                ),
            );
        }
    }
    report
}

fn skip_ws(characters: &[char], mut index: usize) -> usize {
    while characters
        .get(index)
        .copied()
        .is_some_and(crate::pyjson::python_isspace)
    {
        index += 1;
    }
    index
}

/// Python `^\s*(?:[-*]\s*)?(?:Fixes|Closes|Refs)\s+#\d+\b`.
fn has_reference_line(text: &str) -> bool {
    for start in line_starts(text) {
        let mut index = skip_whitespace(text, start);
        if let Some(character) = text[index..].chars().next() {
            if character == '-' || character == '*' {
                index = skip_whitespace(text, index + character.len_utf8());
            }
        }
        for verb in ["Fixes", "Closes", "Refs"] {
            let Some(after) = match_ignore_case(text, index, verb) else {
                continue;
            };
            let mut cursor = after;
            let whitespace_start = cursor;
            cursor = skip_whitespace(text, cursor);
            if cursor == whitespace_start || !text[cursor..].starts_with('#') {
                continue;
            }
            cursor += 1;
            let digits_start = cursor;
            while text.as_bytes().get(cursor).is_some_and(u8::is_ascii_digit) {
                cursor += 1;
            }
            if cursor > digits_start && crate::check::text::boundary_after(text, cursor) {
                return true;
            }
        }
    }
    false
}

/// Python `^\s*(?:[-*]\s*)?No issue\b`.
fn has_no_issue_line(text: &str) -> bool {
    for start in line_starts(text) {
        let mut index = skip_whitespace(text, start);
        if let Some(character) = text[index..].chars().next() {
            if character == '-' || character == '*' {
                index = skip_whitespace(text, index + character.len_utf8());
            }
        }
        if let Some(after) = match_ignore_case(text, index, "No issue") {
            if crate::check::text::boundary_after(text, after) {
                return true;
            }
        }
    }
    false
}

/// Python `re.fullmatch(r"no[.,;]?", value, re.IGNORECASE)`.
fn is_no_value(value: &str) -> bool {
    let lower = value.to_lowercase();
    lower == "no" || lower == "no." || lower == "no," || lower == "no;"
}

/// Python `re.match(r"(?i)yes\s*[—–\-:]+\s*(.+)$", value)` → the captured remainder.
fn yes_capture(value: &str, separators: &[char]) -> Option<String> {
    let characters: Vec<char> = value.chars().collect();
    let mut index = skip_ws(&characters, 0);
    if !value[index..].to_ascii_lowercase().starts_with("yes") {
        return None;
    }
    index += 3;
    let whitespace_start = index;
    index = skip_ws(&characters, index);
    let _ = whitespace_start;
    let separator_start = index;
    while characters
        .get(index)
        .is_some_and(|character| separators.contains(character))
    {
        index += 1;
    }
    if index == separator_start {
        return None;
    }
    index = skip_ws(&characters, index);
    if index >= characters.len() {
        return None;
    }
    Some(characters[index..].iter().collect())
}

/// Python `re.fullmatch(r"R-\d{3,4}", value)`.
fn is_requirement_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if !value.starts_with("R-") {
        return false;
    }
    let digits = &bytes[2..];
    (3..=4).contains(&digits.len()) && digits.iter().all(u8::is_ascii_digit)
}

/// Python `re.fullmatch(r"(?:<[^>]*>|TODO|TBD|\W*)", value)`.
fn is_placeholder(value: &str) -> bool {
    if value == "TODO" || value == "TBD" {
        return true;
    }
    if value.starts_with('<') && value.ends_with('>') && !value[1..value.len() - 1].contains('>') {
        return true;
    }
    value
        .chars()
        .all(|character| !crate::check::text::word_character(character))
}

/// Python `re.fullmatch(r"(?i)no\b[.!]?(?:\s+.*)?", value)`.
fn is_no_default(value: &str) -> bool {
    let characters: Vec<char> = value.chars().collect();
    if !value.to_ascii_lowercase().starts_with("no") {
        return false;
    }
    let mut index = 2;
    if index < characters.len() && crate::check::text::word_character(characters[index]) {
        return false;
    }
    if index < characters.len() && matches!(characters[index], '.' | '!') {
        index += 1;
    }
    if index >= characters.len() {
        return true;
    }
    let rest: String = characters[index..].iter().collect();
    if rest.starts_with(' ') || rest.starts_with('\t') {
        return true;
    }
    false
}

/// Python `re.match(r"(?i)yes\b\s*[—–\-:,]+\s*(.+)$", value)` → the captured remainder.
fn yes_capture_default(value: &str) -> Option<String> {
    let characters: Vec<char> = value.chars().collect();
    if !value.to_ascii_lowercase().starts_with("yes") {
        return None;
    }
    let mut index = 3;
    if index < characters.len() && crate::check::text::word_character(characters[index]) {
        return None;
    }
    index = skip_ws(&characters, index);
    let separator_start = index;
    while characters
        .get(index)
        .is_some_and(|character| matches!(character, '—' | '–' | '-' | ',' | ':'))
    {
        index += 1;
    }
    if index == separator_start {
        return None;
    }
    index = skip_ws(&characters, index);
    if index >= characters.len() {
        return None;
    }
    Some(characters[index..].iter().collect())
}

fn contains_ci(text: &str, needle: &str) -> bool {
    text.to_lowercase().contains(&needle.to_lowercase())
}

/// Python `re.fullmatch(r"[A-Z]\d*", status)`.
fn is_changed_status(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty() && bytes[0].is_ascii_uppercase() && bytes[1..].iter().all(u8::is_ascii_digit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pr_noise_and_fences_are_stripped() {
        assert_eq!(
            remove_fences(&remove_comments("A <!-- hidden --> B\n```\ncode\n```\nC")),
            "A  B\n\nC"
        );
    }

    #[test]
    fn changed_entries_parse_name_status() {
        let entries = parse_changed_entries(&[
            "A\tdocs/features.md".to_string(),
            "R100\told\tnew".to_string(),
            "raw/path".to_string(),
        ]);
        assert_eq!(
            entries[0],
            (Some("A".to_string()), "docs/features.md".to_string())
        );
        assert_eq!(entries[1], (Some("R100".to_string()), "new".to_string()));
        assert_eq!(entries[2], (None, "raw/path".to_string()));
    }

    #[test]
    fn pr_helper_matchers_match_python() {
        assert!(has_reference_line("Fixes #12\n"));
        assert!(has_reference_line("- Refs #7\n"));
        assert!(!has_reference_line("Fixes #\n"));
        assert!(has_no_issue_line("No issue\n"));
        assert!(is_no_value("No."));
        assert!(!is_no_value("maybe"));
        assert_eq!(
            yes_capture("yes — docs/spec/x.md", &['—', '–', '-', ':']),
            Some("docs/spec/x.md".to_string())
        );
        assert!(is_requirement_id("R-014"));
        assert!(!is_requirement_id("R-14"));
        assert!(is_placeholder("<fill me>"));
        assert!(is_placeholder("TODO"));
        assert!(!is_placeholder("ran the tests"));
        assert!(is_no_default("no"));
        assert!(is_no_default("No."));
        assert!(is_no_default("no — unrelated detail"));
        assert!(!is_no_default("maybe"));
        assert_eq!(
            yes_capture_default("yes — x, old behaviour kept behind `y`"),
            Some("x, old behaviour kept behind `y`".to_string())
        );
        assert!(is_changed_status("A"));
        assert!(is_changed_status("R100"));
        assert!(!is_changed_status("a"));
    }

    #[test]
    fn required_rules_reject_empty_or_whitespace_values() {
        let cfg = serde_json::json!({"pr_rules": {"required": ["Test change:"]}});
        for body in [
            "Fixes #1\nSpec change: no\nEvidence: ran it\nTest change:\n",
            "Fixes #1\nSpec change: no\nEvidence: ran it\nTest change:   \n",
            "Fixes #1\nSpec change: no\nEvidence: ran it\n",
        ] {
            let report = pr_check(body, Some(&cfg), None, Path::new("."));
            assert!(
                report
                    .errors
                    .iter()
                    .any(|problem| problem.message.contains("missing `Test change:`")),
                "{body}: {:?}",
                report.errors
            );
        }
        let report = pr_check(
            "Fixes #1\nSpec change: no\nEvidence: ran it\nTest change: none\n",
            Some(&cfg),
            None,
            Path::new("."),
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }

    #[test]
    fn spec_change_cites_only_repo_relative_paths_inside_the_spec_tree() {
        let root = std::env::temp_dir().join(format!(
            "crafty-pr-spec-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(root.join("docs/spec")).expect("create spec tree");
        std::fs::write(root.join("docs/spec/product.md"), "# Product\n").expect("write spec");
        let body = |path: &str| format!("Fixes #1\nSpec change: yes — {path}\nEvidence: x\n");
        for path in ["/etc/hostname", "../outside.md", "~/notes.md"] {
            let report = pr_check(&body(path), None, None, &root);
            assert!(
                report.errors.iter().any(|problem| problem
                    .message
                    .contains("must be a repo-relative path under")),
                "{path}: {:?}",
                report.errors
            );
        }
        let outside = pr_check(&body("docs/reference/guide.md"), None, None, &root);
        assert!(
            outside.errors.iter().any(|problem| problem
                .message
                .contains("not under the configured spec tree")),
            "{:?}",
            outside.errors
        );
        let configured = serde_json::json!({"docs": {"spec_tree": "spec"}});
        let custom = pr_check(
            &body("docs/spec/product.md"),
            Some(&configured),
            None,
            &root,
        );
        assert!(
            custom.errors.iter().any(|problem| problem
                .message
                .contains("not under the configured spec tree")),
            "{:?}",
            custom.errors
        );
        let valid = pr_check(
            &body("docs/spec/product.md"),
            None,
            Some(&["docs/spec/product.md".to_string()]),
            &root,
        );
        assert!(valid.errors.is_empty(), "{:?}", valid.errors);
        let _ = std::fs::remove_dir_all(&root);
    }
}
