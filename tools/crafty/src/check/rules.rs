//! Repository-mode checks for `crafty check`: the Rust port of `crafty_check.py`'s `repo_check`
//! and its `check_*` functions.
//!
//! Every function below is a transcription of the Python function with the same name, including the
//! order in which problems are appended and the exact wording (the differential harness compares
//! stdout/stderr/exit byte for byte). Ordering inside `repo_check` is the Python call order; do not
//! reorder.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::check::config::{
    self, checks_object, configured_commands, days_between, docs_paths, get, get_object,
    in_archive, iter_values, lane_runs, lane_texts, parse_iso_date, tracked_files, AGENTS_FILE,
    SKILLS_DIR,
};
use crate::check::json::Json;
use crate::check::text::{
    boundary_after, boundary_before, code_spans, dirname, front_matter, hard_rule_rows,
    hard_rule_tag, hard_rules, in_test_tree, is_date_text, is_receipt_name, join_path,
    ledger_dates, mentions_in, normalize_rule_text, owner_action_line, py_strip, read_text, rel,
    repo_path, requirement_ids, rule_ids, secret_name, secret_warn, slice_chars, strip_chars,
    strip_fences, tier_alias, truthy, truthy_opt, verified_value,
};
use crate::check::Report;
use crate::provision::labels;
use crate::provision::Host;
use crate::shell::shell_words;

// --------------------------------------------------------------------------- constants

pub(crate) const DEFAULT_AGENTS_MAX: i64 = 9000;
pub(crate) const DEFAULT_SKILL_WARN: i64 = 5000;
pub(crate) const DEFAULT_SKILL_MAX: i64 = 16000;
pub(crate) const DEFAULT_TASK_LOAD: i64 = 12000;
pub(crate) const DEFAULT_CATALOG: i64 = 2500;

/// Every content template is installed for every project (references/76-optional-skills.md).
pub(crate) const TEMPLATE_SKILLS: [&str; 20] = [
    "architecture",
    "testing",
    "ship-change",
    "file-pr",
    "babysit-pr",
    "repro-first",
    "harden",
    "ledger",
    "contract-change",
    "evidence",
    "release",
    "framework-audit",
    "skill-author",
    "docs",
    "decision",
    "coordinate",
    "dependency-and-assets",
    "data-safety",
    "work-units",
    "change-record",
];
pub(crate) const ROLE_SKILLS: [&str; 6] = [
    "planner",
    "reviewer",
    "implementer",
    "verifier",
    "integrator",
    "researcher",
];
pub(crate) const SHIPPED_SKILL: &str = "gitea";

pub(crate) const COMMON_DELIVERY_BASELINE: [&str; 12] = [
    "AGENTS.md",
    "CLAUDE.md",
    ".agents/skills/README.md",
    "docs/spec/workflow.md",
    "docs/reference/guides/host-setup.md",
    "docs/reference/guides/agent-runtime.md",
    ".githooks/pre-commit",
    "tools/crafty/Cargo.toml",
    "tools/crafty/Cargo.lock",
    "tools/crafty/crafty",
    "tools/crafty/src/**",
    "tools/agent_headings.json",
];

pub(crate) const DELIVERY_BASELINE_GITHUB: [&str; 13] = [
    ".github/PULL_REQUEST_TEMPLATE.md",
    ".github/ISSUE_TEMPLATE/bug.yml",
    ".github/ISSUE_TEMPLATE/feature.yml",
    ".github/ISSUE_TEMPLATE/config.yml",
    ".github/labels.md",
    ".github/CODEOWNERS",
    ".github/dependabot.yml",
    ".github/workflows/ci.yml",
    ".github/workflows/agent.yml",
    ".github/workflows/gate.yml",
    ".github/workflows/release.yml",
    ".github/workflows/release-gate.yml",
    ".github/release-notes.md",
];

pub(crate) const DELIVERY_BASELINE_GITEA: [&str; 12] = [
    ".gitea/PULL_REQUEST_TEMPLATE.md",
    ".gitea/ISSUE_TEMPLATE/bug.yml",
    ".gitea/ISSUE_TEMPLATE/feature.yml",
    ".gitea/ISSUE_TEMPLATE/config.yml",
    ".gitea/CODEOWNERS",
    ".gitea/workflows/ci.yml",
    ".gitea/workflows/agent.yml",
    ".gitea/workflows/gate.yml",
    ".gitea/workflows/release.yml",
    ".gitea/workflows/release-gate.yml",
    ".gitea/workflows/dependency-audit.yml",
    ".gitea/release-notes.md",
];

pub(crate) const VALID_MODES: [&str; 4] = ["new", "extend", "upgrade", "replace"];
pub(crate) const CHANGE_SCOPES: [&str; 3] = ["docs", "service", "host"];
pub(crate) const CHANGE_STATUSES: [&str; 4] = ["planned", "in-progress", "done", "abandoned"];
pub(crate) const COVERAGE_TIERS: [&str; 4] = ["check", "deny", "declare", "judge"];
pub(crate) const COVERAGE_HEADERS: [&str; 6] = [
    "风险面",
    "risk surface",
    "surface",
    "资产",
    "边界",
    "契约面",
];
pub(crate) const TRACE_TEXT_EXT: [&str; 24] = [
    ".md", ".txt", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".py", ".rs", ".go", ".c", ".h", ".cc",
    ".cpp", ".hpp", ".lua", ".gd", ".cs", ".java", ".kt", ".dart", ".yml", ".yaml", ".json",
];
pub(crate) const TRACE_EXTRA_EXT: [&str; 2] = [".sql", ".sh"];
pub(crate) const CI_UNMODELLED: [&str; 7] = [
    ".drone.yml",
    ".drone.jsonnet",
    ".gitlab-ci.yml",
    "Jenkinsfile",
    "bitbucket-pipelines.yml",
    ".woodpecker.yml",
    ".cirrus.yml",
];

const PM_BUILTINS: [&str; 47] = [
    "install",
    "i",
    "ci",
    "add",
    "remove",
    "rm",
    "uninstall",
    "update",
    "up",
    "upgrade",
    "init",
    "create",
    "publish",
    "pack",
    "link",
    "unlink",
    "why",
    "list",
    "ls",
    "info",
    "view",
    "search",
    "audit",
    "config",
    "cache",
    "store",
    "doctor",
    "exec",
    "dlx",
    "workspace",
    "workspaces",
    "version",
    "login",
    "logout",
    "owner",
    "access",
    "token",
    "ping",
    "help",
    "import",
    "rebuild",
    "prune",
    "dedupe",
    "set",
    "get",
    "root",
    "bin",
];
const MAKE_NOISE: [&str; 11] = [
    "sure", "it", "the", "this", "that", "a", "an", "no", "yes", "sense", "them",
];

// --------------------------------------------------------------------------- shared helpers

fn python_repr_value(value: &Value) -> String {
    crate::pyjson::py_repr(value)
}

fn python_str_value(value: &Value) -> String {
    crate::pyjson::py_str(value)
}

/// Python `str(value or "")`: falsy values become the empty string.
fn str_or_empty(value: Option<&Value>) -> String {
    value
        .filter(|value| truthy(value))
        .map(python_str_value)
        .unwrap_or_default()
}

fn cfg_falsy(cfg: Option<&Value>) -> bool {
    match cfg {
        None => true,
        Some(Value::Object(object)) => object.is_empty(),
        Some(_) => true,
    }
}

fn host_kind(cfg: Option<&Value>) -> Value {
    get_object(cfg, "hosting")
        .and_then(|hosting| hosting.get("kind").cloned())
        .unwrap_or(Value::Null)
}

fn host_text(cfg: Option<&Value>) -> String {
    match host_kind(cfg) {
        Value::String(text) => text,
        _ => String::new(),
    }
}

/// Python `str(((cfg or {}).get("hosting") or {}).get("kind") or "")`.lower() where kind is a str.
fn host_lower(cfg: Option<&Value>) -> String {
    host_text(cfg).to_lowercase()
}

/// Python `str((cfg.get("hosting") or {}).get("kind") or "github")` (the workflow check's host).
fn workflow_host(cfg: Option<&Value>) -> String {
    match get_object(cfg, "hosting").and_then(|hosting| hosting.get("kind")) {
        Some(value) if truthy(value) => python_str_value(value),
        _ => "github".to_string(),
    }
}

/// Python `int(value)` with `None` for values Python would raise on.
fn py_int_strict(value: Option<&Value>) -> Option<i64> {
    value.and_then(super::text::py_int)
}

/// Python `re.match(r"^\s*\d+\.", rule)`.
fn rule_is_numbered(rule: &str) -> bool {
    let trimmed = rule.trim_start_matches(crate::pyjson::python_isspace);
    let mut digits = 0;
    for character in trimmed.chars() {
        if character.is_ascii_digit() {
            digits += 1;
        } else {
            break;
        }
    }
    digits > 0 && trimmed[digits..].starts_with('.')
}

/// Python `sum`-free helper: `len(text)` in characters.
fn char_len(text: &str) -> usize {
    text.chars().count()
}

/// Python `os.listdir` names (files and directories), unsorted.
fn listdir(path: &Path) -> Vec<String> {
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Python `os.walk` with the checker's directory filters.
fn walk(
    base: &Path,
    filter: &dyn Fn(&Path, &str) -> bool,
    sorted_files: bool,
    mut visit: impl FnMut(&Path, &str),
) {
    fn recurse(
        current: &Path,
        filter: &dyn Fn(&Path, &str) -> bool,
        sorted_files: bool,
        visit: &mut impl FnMut(&Path, &str),
    ) {
        let Ok(entries) = std::fs::read_dir(current) else {
            return;
        };
        let mut directories = Vec::new();
        let mut files = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if file_type.is_dir() {
                if filter(&path, &name) && !config::SKIP_DIRS.contains(&name.as_str()) {
                    directories.push(path);
                }
            } else {
                files.push((name, path));
            }
        }
        if sorted_files {
            files.sort_by(|left, right| left.0.cmp(&right.0));
        }
        for (name, path) in files {
            visit(&path, &name);
        }
        for directory in directories {
            recurse(&directory, filter, sorted_files, visit);
        }
    }
    recurse(base, filter, sorted_files, &mut visit);
}

/// Python `sorted(os.listdir(...))`.
fn sorted_listdir(path: &Path) -> Vec<String> {
    let mut names = listdir(path);
    names.sort();
    names
}

/// Python `exists_in_repo(root, candidate, tracked)`.
fn exists_in_repo(root: &Path, candidate: &str, tracked: Option<&HashSet<String>>) -> bool {
    let candidate = candidate.replace('\\', "/");
    let candidate = candidate.trim_matches('/');
    if candidate.is_empty() || candidate == "." {
        return true;
    }
    let owned;
    let tracked: &HashSet<String> = match tracked {
        Some(tracked) => tracked,
        None => {
            owned = tracked_files(root).into_iter().collect();
            &owned
        }
    };
    if tracked.contains(candidate) {
        return true;
    }
    let prefix = format!("{candidate}/");
    if tracked.iter().any(|path| path.starts_with(&prefix)) {
        return true;
    }
    root.join(candidate).is_dir()
}

/// Python `within_skipped_root(mention)`.
fn within_skipped_root(mention: &str) -> bool {
    let first = mention.split('/').next().unwrap_or(mention);
    config::SKIP_DIRS.contains(&first) || first.starts_with("target")
}

/// Python `re.sub(r":\d+(?:-\d+)?$", "", mention)`.
fn strip_line_suffix(mention: &str) -> String {
    let characters: Vec<char> = mention.chars().collect();
    let mut end = characters.len();
    if end == 0 || !characters[end - 1].is_ascii_digit() {
        return mention.to_string();
    }
    while end > 0 && characters[end - 1].is_ascii_digit() {
        end -= 1;
    }
    if end > 0 && characters[end - 1] == '-' {
        let mut number_end = end - 1;
        while number_end > 0 && characters[number_end - 1].is_ascii_digit() {
            number_end -= 1;
        }
        if number_end < end - 1 && number_end > 0 && characters[number_end - 1] == ':' {
            return characters[..number_end - 1].iter().collect();
        }
    }
    if end > 0 && characters[end - 1] == ':' {
        return characters[..end - 1].iter().collect();
    }
    mention.to_string()
}

/// Python `PLACEHOLDER.search(mention)`.
fn placeholder_mention(mention: &str) -> bool {
    fn boundary_character(character: char) -> bool {
        !character.is_ascii_alphanumeric()
    }
    let characters: Vec<char> = mention.chars().collect();
    let at = |index: usize| characters.get(index).copied();
    let boundary_before = |index: usize| index == 0 || boundary_character(characters[index - 1]);
    let boundary_after =
        |index: usize| index >= characters.len() || boundary_character(characters[index]);
    for start in 0..characters.len() {
        if !boundary_before(start) {
            continue;
        }
        // n{2,} / x{2,}
        for letter in ['n', 'x'] {
            let mut end = start;
            while at(end) == Some(letter) {
                end += 1;
            }
            if end - start >= 2 && boundary_after(end) {
                return true;
            }
        }
        // <[^>]*>
        if at(start) == Some('<') {
            let mut end = start + 1;
            while end < characters.len() && at(end) != Some('>') {
                end += 1;
            }
            if end < characters.len() && boundary_after(end + 1) {
                return true;
            }
        }
        // {{...}}
        if at(start) == Some('{') && at(start + 1) == Some('{') {
            let mut end = start + 2;
            while end + 1 < characters.len() && !(at(end) == Some('}') && at(end + 1) == Some('}'))
            {
                end += 1;
            }
            if end + 1 < characters.len() && boundary_after(end + 2) {
                return true;
            }
        }
        // r-id, ac-n{2,}, t-n{2,}, c-n{2,}, inv-n{2,}
        let lower: String = characters[start..]
            .iter()
            .take(8)
            .collect::<String>()
            .to_lowercase();
        for prefix in ["r-id", "ac-", "t-", "c-", "inv-"] {
            if lower.starts_with(prefix) {
                let mut end = start + prefix.len();
                if prefix.ends_with('-') {
                    let mut count = 0;
                    while at(end) == Some('n') {
                        end += 1;
                        count += 1;
                    }
                    if count >= 2 && boundary_after(end) {
                        return true;
                    }
                } else if boundary_after(end) {
                    return true;
                }
            }
        }
    }
    false
}

/// Python `resolve_mention(from_file, mention, root, tracked)`.
pub(crate) fn resolve_mention(
    from_file: &str,
    mention: &str,
    root: &Path,
    tracked: &HashSet<String>,
) -> Option<String> {
    let m = py_strip(mention);
    if m.is_empty()
        || m.contains("://")
        || m.starts_with('#')
        || m.starts_with('~')
        || m.starts_with('/')
        || m.starts_with("mailto:")
    {
        return None;
    }
    if m.chars().any(|character| "*<>${}…|()=".contains(character)) || m.contains(' ') {
        return None;
    }
    if matches!(m, "N/A" | "n/a" | "N.A.") {
        return None;
    }
    if m.starts_with(':') {
        return None;
    }
    if let Some(colon) = m.find(':') {
        if !m[..colon].contains('/') {
            let after = &m[colon + 1..];
            let digits = after
                .chars()
                .take_while(|character| character.is_ascii_digit())
                .count();
            if digits > 0 {
                return None;
            }
        }
    }
    let lower = m.to_lowercase();
    if ["origin/", "upstream/", "refs/", "remotes/"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || matches!(m, "HEAD" | "FETCH_HEAD")
    {
        return None;
    }
    let m = m.split('#').next().unwrap_or("");
    let m = strip_line_suffix(m);
    let m = m.trim_end_matches('/');
    if m.is_empty() || m == "." || m == ".." {
        return None;
    }
    if placeholder_mention(m) {
        return None;
    }
    if within_skipped_root(m) {
        return None;
    }
    let folder = dirname(from_file);
    let mut candidates: Vec<String> = Vec::new();
    if let Some(rest) = m.strip_prefix("./") {
        candidates.push(super::text::normpath(&format!("./{rest}")));
        candidates.push(super::text::normpath(&join_path(folder, m)));
    } else if let Some(_rest) = m.strip_prefix("../") {
        candidates.push(super::text::normpath(&join_path(folder, m)));
    } else {
        if !m.contains('/') {
            return None;
        }
        candidates.push(super::text::normpath(m));
        candidates.push(super::text::normpath(&join_path(folder, m)));
    }
    for candidate in &candidates {
        if candidate.starts_with("..") {
            continue;
        }
        if within_skipped_root(candidate) {
            continue;
        }
        if exists_in_repo(root, candidate, Some(tracked)) {
            return None;
        }
    }
    let explicit = m.starts_with("./") || m.starts_with("../");
    let first = candidates[0].split('/').next().unwrap_or("");
    if !explicit && !exists_in_repo(root, first, Some(tracked)) {
        return None;
    }
    Some(candidates[0].clone())
}

/// Python `router_skills(agents_text)`.
pub(crate) fn router_skills(agents_text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for line in super::text::python_splitlines(agents_text) {
        if !crate::check::text::router_row(line) {
            continue;
        }
        for span in code_spans(line) {
            let span = py_strip(span);
            if let Some(rest) = span.strip_prefix(".agents/skills/") {
                if let Some(name) = rest.strip_suffix("/SKILL.md") {
                    if !name.is_empty()
                        && !name.contains('/')
                        && !name.chars().any(crate::pyjson::python_isspace)
                    {
                        found.insert(name.to_string());
                    }
                }
            }
        }
    }
    found
}

/// Python `actual_skills(root)`.
pub(crate) fn actual_skills(root: &Path) -> BTreeSet<String> {
    let skills_root = root.join(SKILLS_DIR);
    if !skills_root.is_dir() {
        return BTreeSet::new();
    }
    listdir(&skills_root)
        .into_iter()
        .filter(|name| skills_root.join(name).join("SKILL.md").is_file())
        .collect()
}

/// Python `read_first_specs(root, skill, spec_tree, spec_index)`.
fn read_first_specs(root: &Path, skill: &str, spec_tree: &str, spec_index: &str) -> Vec<String> {
    let text = read_text(&root.join(SKILLS_DIR).join(skill).join("SKILL.md")).unwrap_or_default();
    let Some(section) = read_first_section(&text) else {
        return Vec::new();
    };
    let tree = format!("{}/", spec_tree.trim_end_matches('/'));
    let mut found = Vec::new();
    for span in code_spans(section) {
        let candidate = repo_path(py_strip(span.split('#').next().unwrap_or("")));
        if candidate.is_empty()
            || candidate.starts_with('/')
            || candidate.starts_with('~')
            || candidate.split('/').any(|part| part == "..")
        {
            continue;
        }
        if !candidate.starts_with(&tree)
            || candidate == spec_index
            || candidate.ends_with("/README.md")
        {
            continue;
        }
        if root.join(candidate).is_file() {
            found.push(candidate.to_string());
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Python `READ_FIRST_SECTION.search(text)`'s captured section.
fn read_first_section(text: &str) -> Option<&str> {
    let mut offset = 0;
    for line in super::text::python_splitlines(text) {
        let characters: Vec<char> = line.chars().collect();
        let mut hashes = 0;
        while characters.get(hashes) == Some(&'#') {
            hashes += 1;
        }
        if hashes == 2 {
            let mut index = 2;
            index = skip_ws(&characters, index);
            let rest: String = characters[index..].iter().collect();
            if let Some(after) = starts_with_ci(&rest, "read first") {
                let trailing = skip_ws(&characters, index + after_char_count(&rest, 0, after));
                let tail: String = characters[trailing..].iter().collect();
                if py_strip(&tail).is_empty() {
                    let content_start = offset + line.len();
                    let rest_text = &text[content_start..];
                    let mut next = 0;
                    let mut next_offset = 0;
                    for next_line in super::text::python_splitlines(rest_text) {
                        if next_heading_line(next_line, 2) {
                            return Some(&rest_text[..next_offset]);
                        }
                        next_offset += next_line.len() + 1;
                        next += 1;
                    }
                    let _ = next;
                    return Some(rest_text);
                }
            }
        }
        offset += line.len() + 1;
    }
    None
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

fn starts_with_ci(text: &str, prefix: &str) -> Option<usize> {
    let head = text.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(head.chars().count())
    } else {
        None
    }
}

fn after_char_count(_text: &str, _start: usize, count: usize) -> usize {
    count
}

fn next_heading_line(line: &str, max_hashes: usize) -> bool {
    let characters: Vec<char> = line.chars().collect();
    let mut hashes = 0;
    while characters.get(hashes) == Some(&'#') && hashes < max_hashes {
        hashes += 1;
    }
    if hashes == 0 || (hashes == max_hashes && characters.get(hashes) == Some(&'#')) {
        return false;
    }
    characters
        .get(hashes)
        .copied()
        .is_some_and(crate::pyjson::python_isspace)
}

// --------------------------------------------------------------------------- 1. AGENTS.md size

/// Python `check_agents_size`.
pub(crate) fn check_agents_size(report: &mut Report, root: &Path, cfg: Option<&Value>) -> String {
    let Some(text) = read_text(&root.join(AGENTS_FILE)) else {
        report.error(
            super::text::path_string(root),
            "AGENTS.md is missing: run /crafty",
        );
        return String::new();
    };
    let mut cap = DEFAULT_AGENTS_MAX;
    if let Some(caps) = config::caps(cfg) {
        if let Some(value) = caps.get("agents") {
            if let Some(parsed) = super::text::py_int(value) {
                cap = parsed;
            }
        }
    }
    let length = char_len(&text);
    if length > cap as usize {
        report.error(
            AGENTS_FILE,
            format!(
                "{length} characters exceeds the {cap}-character cap: move detail into skills or docs/spec/"
            ),
        );
    }
    let rules = hard_rules(&text);
    let numbered = rules.iter().any(|rule| rule_is_numbered(rule));
    if !rules.is_empty() && numbered {
        for rule in rules.iter().filter(|rule| hard_rule_tag(rule).is_none()) {
            report.warn(
                AGENTS_FILE,
                format!(
                    "hard rule has no strength tag (`— check:` / `— deny:` / `— declare:` / `— judge:`): {}",
                    slice_chars(rule, 80)
                ),
            );
        }
    }
    if rules.len() > 10 {
        report.warn(
            AGENTS_FILE,
            format!(
                "{} hard rules; keep at most 10 and move the rest to docs/spec/principles.md",
                rules.len()
            ),
        );
    }
    text
}

// --------------------------------------------------------------------------- 2/3. router + skills

/// Python `check_router`.
pub(crate) fn check_router(
    report: &mut Report,
    root: &Path,
    agents_text: &str,
) -> BTreeSet<String> {
    let skills = actual_skills(root);
    let routed = router_skills(agents_text);
    for name in skills.difference(&routed) {
        report.error(
            AGENTS_FILE,
            format!("the routing table does not list {SKILLS_DIR}/{name}/SKILL.md"),
        );
    }
    for name in routed.difference(&skills) {
        report.error(
            AGENTS_FILE,
            format!(
                "the routing table lists {SKILLS_DIR}/{name}/SKILL.md but no such skill exists"
            ),
        );
    }
    if !skills.is_empty() && routed.is_empty() {
        report.error(
            AGENTS_FILE,
            "no routing table found: add rows `| `.agents/skills/<name>/SKILL.md` | <when> |`",
        );
    }
    let readme = read_text(&root.join(SKILLS_DIR).join("README.md"));
    if let Some(readme) = readme {
        let mut linked: BTreeSet<String> = BTreeSet::new();
        for line in super::text::python_splitlines(&readme) {
            if !crate::check::text::router_row(line) {
                continue;
            }
            linked.extend(crate::check::text::readme_skill_links(line));
            if let Some(cell) = crate::check::text::readme_skill_cell(line) {
                if skills.contains(&cell) {
                    linked.insert(cell);
                }
            }
        }
        for name in skills.difference(&linked) {
            report.error(
                format!("{SKILLS_DIR}/README.md"),
                format!("the table does not list {name}"),
            );
        }
        for name in linked.difference(&skills) {
            report.error(
                format!("{SKILLS_DIR}/README.md"),
                format!("the table lists {name}, which has no SKILL.md"),
            );
        }
    } else if !skills.is_empty() {
        report.warn(
            SKILLS_DIR,
            "README.md is missing (it is the human index of the skill folder)",
        );
    }
    skills
}

/// Python `check_skills`.
pub(crate) fn check_skills(
    report: &mut Report,
    root: &Path,
    cfg: Option<&Value>,
    skills: &BTreeSet<String>,
) {
    let warn_at = match config::caps(cfg).and_then(|caps| caps.get("skill")) {
        Some(value) => super::text::py_int(value).unwrap_or(DEFAULT_SKILL_WARN),
        None => DEFAULT_SKILL_WARN,
    };
    let hard_max = match config::caps(cfg).and_then(|caps| caps.get("skill_max")) {
        Some(value) => super::text::py_int(value).unwrap_or(DEFAULT_SKILL_MAX),
        None => DEFAULT_SKILL_MAX,
    };
    let mut exempt: BTreeMap<String, String> = BTreeMap::new();
    {
        let entries = iter_values(get(cfg, "skill_exceptions"));
        for entry in &entries {
            let Value::Object(entry) = entry else {
                report.error(
                    ".crafty.json",
                    "skill_exceptions entries must be objects with `skill` and `reason`",
                );
                continue;
            };
            let mut name = str_or_empty(entry.get("skill"));
            let path = str_or_empty(entry.get("path")).replace('\\', "/");
            if name.is_empty() && path.ends_with("/SKILL.md") {
                let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
                if parts.len() >= 2 {
                    name = parts[parts.len() - 2].to_string();
                }
            }
            let reason = str_or_empty(entry.get("reason"));
            let reason = py_strip(&reason);
            if name.is_empty() {
                report.error(
                        ".crafty.json",
                        "a skill_exceptions entry has no `skill` (or a .agents/skills/<name>/SKILL.md path)",
                    );
                continue;
            }
            if !skills.contains(&name) {
                report.error(
                    ".crafty.json",
                    format!(
                        "skill_exceptions names {}, which is not a skill in {SKILLS_DIR}/",
                        python_repr_value(&Value::String(name.clone()))
                    ),
                );
                continue;
            }
            if reason.is_empty() {
                report.error(
                        ".crafty.json",
                        format!(
                            "skill_exceptions entry for {} needs a `reason`: why one trigger is this long",
                            python_repr_value(&Value::String(name.clone()))
                        ),
                    );
                continue;
            }
            exempt.insert(name, reason.to_string());
        }
    }
    let skills_root = root.join(SKILLS_DIR);
    if !skills_root.is_dir() {
        report.error(
            super::text::path_string(root),
            format!("{SKILLS_DIR}/ is missing: the framework has no skills"),
        );
        return;
    }
    for name in sorted_listdir(&skills_root) {
        let skill_file = skills_root.join(&name).join("SKILL.md");
        if !skill_file.is_file() {
            continue;
        }
        let text = read_text(&skill_file).unwrap_or_default();
        let path = format!("{SKILLS_DIR}/{name}/SKILL.md");
        let Some(fields) = front_matter(&text) else {
            report.error(path, "no front matter with name and description");
            continue;
        };
        let field_name = super::text::field(&fields, "name");
        if field_name != Some(name.as_str()) {
            let rendered = match field_name {
                Some(value) => crate::pyjson::py_str_repr(value),
                None => "None".to_string(),
            };
            report.error(
                path.clone(),
                format!(
                    "front matter name {rendered} is not the folder name {}",
                    crate::pyjson::py_str_repr(&name)
                ),
            );
        }
        let description = super::text::field(&fields, "description").unwrap_or("");
        if py_strip(description).is_empty() {
            report.error(path.clone(), "front matter has no description");
        } else if !description.to_lowercase().starts_with("use when") {
            report.warn(
                path.clone(),
                "description should start with the English token `Use when` (the text after it follows the project language)",
            );
        }
        let characters = char_len(&text);
        if exempt.contains_key(&name) {
            continue;
        }
        if characters > hard_max as usize {
            report.error(
                path,
                format!(
                    "{characters} characters exceeds the {hard_max}-character safety valve: split the trigger by phase, or record it in .crafty.json skill_exceptions with the reason one trigger needs it"
                ),
            );
        } else if characters > warn_at as usize {
            report.warn(
                path,
                format!(
                    "{characters} characters is over the {warn_at}-character budget: a skill is one trigger, not two — split it by phase (references/21-skills.md §7), or record skill_exceptions with the reason"
                ),
            );
        }
    }
    if !exempt.is_empty() {
        report.info_set(
            "skill_exceptions",
            Json::strings(&exempt.keys().cloned().collect::<Vec<String>>()),
        );
    }
}

// --------------------------------------------------------------------------- 4. template skills

/// Python `check_template_skills`.
pub(crate) fn check_template_skills(
    report: &mut Report,
    root: &Path,
    cfg: Option<&Value>,
    agents_text: &str,
    skills: &BTreeSet<String>,
) {
    let installed_value = get(cfg, "framework_skills");
    let installed: Vec<&Value> = match installed_value {
        Some(Value::Array(items)) => items.iter().collect(),
        _ => Vec::new(),
    };
    let installed_present =
        matches!(installed_value, Some(Value::Array(items)) if !items.is_empty());
    let workflow_enabled =
        truthy_opt(get_object(cfg, "workflow").and_then(|workflow| workflow.get("enabled")));
    let new_style = workflow_enabled || installed_present;
    let mut installed_names: Vec<String> = installed
        .iter()
        .filter_map(|value| match value {
            Value::String(text) => Some(text.clone()),
            _ => None,
        })
        .collect();
    if !installed_present {
        let message =
            "`framework_skills` is missing/empty: the full template-backed skill set is not \
                       installed; run /crafty refresh (references/76-optional-skills.md)";
        if !new_style {
            if !skills.is_empty() {
                report.warn(".crafty.json", message);
            }
            return;
        }
        report.error(".crafty.json", message);
        installed_names = Vec::new();
    }
    let slug = py_strip(&str_or_empty(get(cfg, "slug"))).to_string();
    if slug.is_empty() {
        report.error(
            ".crafty.json",
            "slug is empty: cannot derive the template-backed skill folders",
        );
        return;
    }
    let host = host_lower(cfg);
    let mut expected: BTreeMap<String, String> = BTreeMap::new();
    for topic in TEMPLATE_SKILLS {
        expected.insert(
            format!("{slug}-{topic}"),
            format!("templates/skill/{topic}.md.tmpl"),
        );
    }
    for role in ROLE_SKILLS {
        expected.insert(
            role.to_string(),
            format!("templates/agent-skills/{role}.md.tmpl"),
        );
    }
    if host == "gitea" {
        expected.insert(
            SHIPPED_SKILL.to_string(),
            "templates/skills/gitea/".to_string(),
        );
    }
    let readme = read_text(&root.join(SKILLS_DIR).join("README.md")).unwrap_or_default();
    let mut covered: BTreeSet<String> = BTreeSet::new();
    for entry in iter_values(get(cfg, "load_sets")) {
        if let Value::Object(entry) = &entry {
            if let Some(Value::Array(items)) = entry.get("skills") {
                for skill in items {
                    covered.insert(python_str_value(skill));
                }
            }
        }
    }
    for (name, source) in &expected {
        let relative = format!("{SKILLS_DIR}/{name}/SKILL.md");
        if !root.join(&relative).is_file() {
            report.error(
                relative,
                format!(
                    "missing template-backed skill: crafty installs every template ({source}); run /crafty refresh (references/76-optional-skills.md)"
                ),
            );
            continue;
        }
        if !installed_names.iter().any(|installed| installed == name) {
            report.error(
                ".crafty.json",
                format!(
                    "`framework_skills` omits {}, installed from {source}: every template-backed skill is framework",
                    crate::pyjson::py_str_repr(name)
                ),
            );
        }
        if !agents_text.contains(&format!("{SKILLS_DIR}/{name}/SKILL.md")) {
            report.error(
                AGENTS_FILE,
                format!("the routing table does not list {relative}"),
            );
        }
        if !readme.contains(&format!("{name}/SKILL.md")) {
            report.error(
                format!("{SKILLS_DIR}/README.md"),
                format!("the table does not list {name}"),
            );
        }
        if !covered.contains(name) {
            report.error(
                ".crafty.json",
                format!(
                    "no `load_set` loads {}: every installed skill needs a task that loads it (references/21-skills.md §1)",
                    crate::pyjson::py_str_repr(name)
                ),
            );
        }
    }
    report.info_set("template_skills", Json::int(expected.len()));
}

// --------------------------------------------------------------------------- 5. load sets

/// Python `check_load_sets`.
pub(crate) fn check_load_sets(
    report: &mut Report,
    root: &Path,
    cfg: Option<&Value>,
    skills: &BTreeSet<String>,
) {
    let sets: Vec<Value> = iter_values(get(cfg, "load_sets"));
    if sets.is_empty() {
        if !skills.is_empty() {
            report.warn(
                ".crafty.json",
                "no `load_sets`: nothing measures what one task loads; add one entry per recurring task (references/21-skills.md §1)",
            );
        }
        report.info_set("load_sets", Json::Int(0));
        return;
    }
    let budget = match config::caps(cfg).and_then(|caps| caps.get("task_load")) {
        Some(value) => super::text::py_int(value).unwrap_or(DEFAULT_TASK_LOAD),
        None => DEFAULT_TASK_LOAD,
    };
    let mut covered: BTreeSet<String> = BTreeSet::new();
    let mut specs_by_skill: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (index, entry) in sets.iter().enumerate() {
        let Value::Object(entry) = entry else {
            report.error(
                ".crafty.json",
                format!("load_sets[{index}] must be an object with `task` and `skills`"),
            );
            continue;
        };
        let task_value = entry.get("task").filter(|value| truthy(value));
        let task = match task_value {
            Some(value) => py_strip(&python_str_value(value)).to_string(),
            None => String::new(),
        };
        let task = if task.is_empty() {
            format!("load_sets[{index}]")
        } else {
            task
        };
        let skills_value = entry.get("skills");
        let specs_value = entry.get("specs").filter(|value| truthy(value));
        let skills_ok = matches!(skills_value, Some(Value::Array(_)));
        let specs_ok = specs_value.is_none() || matches!(specs_value, Some(Value::Array(_)));
        if !skills_ok || !specs_ok {
            report.error(
                ".crafty.json",
                format!("{task}: `skills` and `specs` must be lists"),
            );
            continue;
        }
        let named: Vec<String> = match skills_value {
            Some(Value::Array(items)) => items.iter().map(python_str_value).collect(),
            _ => Vec::new(),
        };
        let specs: Vec<String> = match specs_value {
            Some(Value::Array(items)) => items.iter().map(python_str_value).collect(),
            _ => Vec::new(),
        };
        if named.len() > 3 && !named.iter().any(|name| name.ends_with("-index")) {
            report.warn(
                ".crafty.json",
                format!(
                    "{task}: the task loads {} skills: a workflow that spans more than three gets a short `<slug>-index` skill (references/21-skills.md §7)",
                    named.len()
                ),
            );
        }
        let mut total = 0usize;
        for name in &named {
            if !skills.contains(name) {
                report.error(
                    ".crafty.json",
                    format!(
                        "{task}: loads {}, which is not a skill in {SKILLS_DIR}/",
                        crate::pyjson::py_str_repr(name)
                    ),
                );
                continue;
            }
            covered.insert(name.clone());
            specs_by_skill
                .entry(name.clone())
                .or_default()
                .extend(specs.iter().cloned());
            total += char_len(
                &read_text(&root.join(SKILLS_DIR).join(name).join("SKILL.md")).unwrap_or_default(),
            );
        }
        for spec in &specs {
            let full = root.join(spec);
            if !full.is_file() {
                report.error(
                    ".crafty.json",
                    format!(
                        "{task}: loads {}, which does not exist",
                        crate::pyjson::py_str_repr(spec)
                    ),
                );
                continue;
            }
            total += char_len(&read_text(&full).unwrap_or_default());
        }
        if total > budget as usize {
            report.error(
                ".crafty.json",
                format!(
                    "{task}: the load set is {total} characters, over the {budget}-character task budget: split the task's skills or raise caps.task_load with a reason"
                ),
            );
        }
    }
    for name in skills.difference(&covered) {
        report.warn(
            ".crafty.json",
            format!(
                "{} is in no load_set: nothing loads it on purpose — add it to a task's set or retire it",
                crate::pyjson::py_str_repr(name)
            ),
        );
    }
    let paths = docs_paths(cfg);
    if !paths.spec_tree.is_empty() {
        for name in &covered {
            for cited in read_first_specs(root, name, &paths.spec_tree, &paths.spec_index) {
                let listed = specs_by_skill
                    .get(name)
                    .is_some_and(|specs| specs.contains(&cited));
                if !listed {
                    report.warn(
                        format!("{SKILLS_DIR}/{name}/SKILL.md"),
                        format!(
                            "`Read first` cites `{cited}`, but no load_set that loads `{name}` lists it: add it to that load set's `specs` (or drop the read) so the task budget measures it (references/21-skills.md §1)"
                        ),
                    );
                }
            }
        }
    }
    report.info_set("load_sets", Json::int(sets.len()));
}

// --------------------------------------------------------------------------- 6/7. hard rules

/// Python `check_hard_rules`.
pub(crate) fn check_hard_rules(
    report: &mut Report,
    root: &Path,
    cfg: Option<&Value>,
    agents_text: &str,
) {
    let rules = hard_rules(agents_text);
    let rows = hard_rule_rows(agents_text);
    if rules.is_empty() && rows.is_empty() {
        report.warn(
            AGENTS_FILE,
            "no numbered `## Hard rules` and no rule table: the framework states no hard rule",
        );
        return;
    }
    if !rows.is_empty() {
        for (index, (rule, enforcer)) in rows.iter().enumerate() {
            if enforcer.is_empty() {
                report.warn(
                    AGENTS_FILE,
                    format!(
                        "hard rule table row {} names no enforcer: add the command, label or review step ({})",
                        index + 1,
                        slice_chars(rule, 60)
                    ),
                );
            }
        }
        report.info_set("hard_rule_table_rows", Json::int(rows.len()));
    }
    if rules.is_empty() {
        return;
    }
    let numbered = rules.iter().any(|rule| rule_is_numbered(rule));
    let tagged = rules
        .iter()
        .filter(|rule| hard_rule_tag(rule).is_some())
        .count();
    if !numbered && tagged == 0 {
        report.warn(
            AGENTS_FILE,
            "hard rules are a bullet list; map each to a tier tag (`— check:` / `— deny:` / `— declare:` / `— judge:`) or keep it advisory (references/50-enforcement.md §1)",
        );
        report.info_set("hard_rule_bullets", Json::int(rules.len()));
        return;
    }
    for (index, rule) in rules.iter().enumerate() {
        let Some(tag) = hard_rule_tag(rule) else {
            report.error(
                AGENTS_FILE,
                format!(
                    "hard rule {} has no strength tag: end it with `— check: <command>`, `— deny: <host setting>`, `— declare: <declaration/label>` or `— judge: <review step>`",
                    index + 1
                ),
            );
            continue;
        };
        if tier_alias(&tag) != "check" {
            continue;
        }
        let commands: Vec<&str> = code_spans(rule)
            .into_iter()
            .filter(|span| py_strip(span).contains(' '))
            .collect();
        if commands.is_empty() {
            report.warn(
                AGENTS_FILE,
                format!(
                    "hard rule {} is tagged `check` but names no command: a check rule is a command that decides",
                    index + 1
                ),
            );
            continue;
        }
        let results: Vec<(&str, Option<bool>)> = commands
            .iter()
            .map(|command| (*command, config::command_resolves(root, command, cfg)))
            .collect();
        if results.iter().any(|(_, result)| *result == Some(true)) {
            continue;
        }
        let unknown: Vec<&str> = results
            .iter()
            .filter(|(_, result)| result.is_none())
            .map(|(command, _)| *command)
            .collect();
        if !unknown.is_empty() {
            report.warn(
                AGENTS_FILE,
                format!(
                    "hard rule {} is `check` but `{}` cannot be verified here: cite a package script, a make/just target, a configured `checks` command or an existing script path",
                    index + 1,
                    unknown[0]
                ),
            );
        } else {
            report.warn(
                AGENTS_FILE,
                format!(
                    "hard rule {} is `check` but none of its commands resolves in this repository",
                    index + 1
                ),
            );
        }
    }
}

/// Python `check_check_wiring`.
pub(crate) fn check_check_wiring(
    report: &mut Report,
    root: &Path,
    cfg: Option<&Value>,
    agents_text: &str,
) {
    let rules = hard_rules(agents_text);
    if rules.is_empty() {
        return;
    }
    let checks = checks_object(cfg);
    let configured = configured_commands(cfg);
    let texts = lane_texts(root, cfg);
    let mode = match checks
        .and_then(|checks| checks.get("require_wired"))
        .filter(|value| truthy(value))
    {
        Some(value) => python_str_value(value).to_lowercase(),
        None => "warn".to_string(),
    };
    let hard = mode == "error";
    let mut wired = 0usize;
    for (index, rule) in rules.iter().enumerate() {
        let Some(tag) = hard_rule_tag(rule) else {
            continue;
        };
        if tier_alias(&tag) != "check" {
            continue;
        }
        let commands: Vec<String> = code_spans(rule)
            .into_iter()
            .filter(|span| py_strip(span).contains(' '))
            .map(|span| py_strip(span).to_string())
            .collect();
        if commands.is_empty() {
            continue;
        }
        let unwired: Vec<&String> = commands
            .iter()
            .filter(|command| !lane_runs(command, &texts, &configured))
            .collect();
        if unwired.is_empty() {
            wired += 1;
            continue;
        }
        for command in unwired {
            let message = format!(
                "hard rule {} is `check` but no configured lane runs `{command}`: add it to `checks.fast`/`checks.full` (or a host CI file), cite that lane command, or retag it `judge:` with the review step named (references/50-enforcement.md §6)",
                index + 1
            );
            if hard {
                report.error(AGENTS_FILE, message);
            } else {
                report.warn(AGENTS_FILE, message);
            }
        }
    }
    report.info_set("wired_check_rules", Json::int(wired));
}

/// Checkout-isolation wiring: the generated pre-commit hook must run the `worktree check` guard, and
/// `.crafty.json` must record the `worktree` block. Warnings only: the guard is a local hook (CI
/// runner clones do not run it), so the repo-mode detector reports a missing guard instead of
/// failing a build, and a project that keeps its own hook shape is left alone.
pub(crate) fn check_worktree_wiring(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let hook = read_text(&root.join(".githooks").join("pre-commit")).unwrap_or_default();
    if hook.is_empty() || !hook.contains("tools/crafty") {
        return;
    }
    if !hook.contains("worktree check") {
        report.warn(
            ".githooks/pre-commit",
            "the pre-commit hook does not run the `crafty worktree check` guard: the primary checkout can be used for authoring, so a second session switching or restoring it loses the work (references/22-parallel-work.md §3); re-run /crafty to re-render the hook",
        );
    }
    if cfg.and_then(|value| value.get("worktree")).is_none() {
        report.warn(
            ".crafty.json",
            "`worktree` settings are missing: re-run /crafty to record `worktree.enabled` and `worktree.root` for the checkout-isolation guard (references/22-parallel-work.md §3)",
        );
    }
}

// --------------------------------------------------------------------------- 8/9. catalog + nested

/// Python `check_catalog`.
pub(crate) fn check_catalog(
    report: &mut Report,
    root: &Path,
    cfg: Option<&Value>,
    skills: &BTreeSet<String>,
) {
    let cap = match config::caps(cfg).and_then(|caps| caps.get("catalog")) {
        Some(value) => super::text::py_int(value).unwrap_or(DEFAULT_CATALOG),
        None => DEFAULT_CATALOG,
    };
    let mut total = 0usize;
    for name in skills {
        let text =
            read_text(&root.join(SKILLS_DIR).join(name).join("SKILL.md")).unwrap_or_default();
        let fields = front_matter(&text).unwrap_or_default();
        total +=
            char_len(name) + char_len(super::text::field(&fields, "description").unwrap_or(""));
    }
    if total > cap as usize {
        report.warn(
            SKILLS_DIR,
            format!(
                "the skill catalog is {total} characters of names and descriptions (budget {cap}): every task carries it, so merge skills or shorten descriptions"
            ),
        );
    }
    report.info_set("catalog", Json::int(total));
}

/// Python `check_nested_agents`.
pub(crate) fn check_nested_agents(
    report: &mut Report,
    root: &Path,
    agents_text: &str,
    cfg: Option<&Value>,
) {
    for path in tracked_files(root) {
        if !path.ends_with("AGENTS.md") || path == AGENTS_FILE {
            continue;
        }
        if in_archive(&path, cfg) {
            continue;
        }
        let text = read_text(&root.join(&path)).unwrap_or_default();
        let body = super::text::python_splitlines(&text);
        if body.len() > 80 {
            report.warn(
                &path,
                format!(
                    "nested AGENTS.md is {} lines; it narrows the root router and stays under 80",
                    body.len()
                ),
            );
        }
        let head = body
            .iter()
            .take(6)
            .cloned()
            .collect::<Vec<&str>>()
            .join("\n");
        if !head.contains("AGENTS.md") {
            report.warn(
                &path,
                "nested AGENTS.md should say in its first lines that it applies under its path and adds to the root `AGENTS.md`",
            );
        }
        let parent = format!(
            "{}/",
            path.rsplit_once('/')
                .map(|(parent, _)| parent)
                .unwrap_or(&path)
        );
        if !agents_text.contains(&path) && !agents_text.contains(&parent) {
            report.warn(
                &path,
                "nested AGENTS.md is not listed in the root AGENTS.md (Documents or routing table)",
            );
        }
    }
}

// --------------------------------------------------------------------------- 10. checks config

/// Python `check_checks_config`.
pub(crate) fn check_checks_config(
    report: &mut Report,
    _root: &Path,
    cfg: Option<&Value>,
    agents_text: &str,
) {
    if cfg_falsy(cfg) {
        return;
    }
    let Some(config_object) = cfg.and_then(|value| value.as_object()) else {
        return;
    };
    if config_object.contains_key("tier") {
        report.warn(
            ".crafty.json",
            "`tier` was removed: generation depth follows project facts, not a preset; delete the key",
        );
    }
    let empty = serde_json::Map::new();
    let checks = checks_object(cfg).unwrap_or(&empty);
    let agents = py_strip(&str_or_empty(checks.get("agents"))).to_string();
    if agents.is_empty() {
        report.error(
            ".crafty.json",
            "checks.agents is missing: the CI gate must run `crafty check` (tools/crafty)",
        );
    } else if !is_crafty_check_command(&agents) {
        report.warn(
            ".crafty.json",
            "checks.agents does not run the crafty check (`crafty check` or the `tools/crafty/crafty` shim): the drift check must be the gate",
        );
    }
    for lane in ["fast", "full"] {
        let value = py_strip(&str_or_empty(checks.get(lane))).to_string();
        if value.is_empty() {
            report.warn(
                ".crafty.json",
                format!(
                    "checks.{lane} is missing: record the real command (or `TODO` until the toolchain exists)"
                ),
            );
        } else if value.to_uppercase().starts_with("TODO") {
            report.warn(".crafty.json", format!("checks.{lane} is still TODO"));
        }
    }
    if let Some(wired) = checks.get("require_wired").filter(|value| !value.is_null()) {
        let wired = python_str_value(wired).to_lowercase();
        if wired != "warn" && wired != "error" {
            report.warn(
                ".crafty.json",
                "checks.require_wired must be `warn` or `error`",
            );
        }
    }
    let fast = py_strip(&str_or_empty(checks.get("fast"))).to_string();
    if let Some(captured) = commands_before_every_commit(agents_text) {
        if !fast.is_empty() && captured != fast {
            report.warn(
                AGENTS_FILE,
                format!(
                    "AGENTS.md says `{captured}` before every commit, but .crafty.json checks.fast is `{fast}`"
                ),
            );
        }
    }
    let full = py_strip(&str_or_empty(checks.get("full"))).to_string();
    if let Some(captured) = ci_runs_command(agents_text) {
        if !full.is_empty() && captured != full {
            report.warn(
                AGENTS_FILE,
                format!(
                    "AGENTS.md says CI runs `{captured}`, but .crafty.json checks.full is `{full}`"
                ),
            );
        }
    }
}

/// Python `re.search(r"(?im)^\s*[-*]?\s*Commands:\s*`([^`]+)`\s*before every commit", text)`.
fn commands_before_every_commit(agents_text: &str) -> Option<String> {
    for line in super::text::python_splitlines(agents_text) {
        let characters: Vec<char> = line.chars().collect();
        let mut index = skip_ws(&characters, 0);
        if matches!(characters.get(index), Some('-') | Some('*')) {
            index = skip_ws(&characters, index + 1);
        }
        let rest: String = characters[index..].iter().collect();
        let Some(after) = starts_with_ci(&rest, "commands:") else {
            continue;
        };
        let mut cursor = index + after;
        cursor = skip_ws(&characters, cursor);
        if characters.get(cursor) != Some(&'`') {
            continue;
        }
        cursor += 1;
        let start = cursor;
        while cursor < characters.len() && characters[cursor] != '`' {
            cursor += 1;
        }
        if cursor >= characters.len() || cursor == start {
            continue;
        }
        let captured: String = characters[start..cursor].iter().collect();
        cursor += 1;
        cursor = skip_ws(&characters, cursor);
        let tail: String = characters[cursor..].iter().collect();
        if starts_with_ci(&tail, "before every commit").is_some() {
            return Some(captured);
        }
    }
    None
}

/// Python `re.search(r"(?im)^\s*[-*]?\s*CI runs\s*`([^`]+)`", text)`.
fn ci_runs_command(agents_text: &str) -> Option<String> {
    for line in super::text::python_splitlines(agents_text) {
        let characters: Vec<char> = line.chars().collect();
        let mut index = skip_ws(&characters, 0);
        if matches!(characters.get(index), Some('-') | Some('*')) {
            index = skip_ws(&characters, index + 1);
        }
        let rest: String = characters[index..].iter().collect();
        let Some(after) = starts_with_ci(&rest, "ci runs") else {
            continue;
        };
        let mut cursor = index + after;
        cursor = skip_ws(&characters, cursor);
        if characters.get(cursor) != Some(&'`') {
            continue;
        }
        cursor += 1;
        let start = cursor;
        while cursor < characters.len() && characters[cursor] != '`' {
            cursor += 1;
        }
        if cursor >= characters.len() || cursor == start {
            continue;
        }
        return Some(characters[start..cursor].iter().collect());
    }
    None
}

// --------------------------------------------------------------------------- work-item hierarchy

/// `hierarchy.model` in `.crafty.json`: `strict` (default) means the host milestone object is the
/// milestone and every task is its own issue; the spec/acceptance issue keeps only the acceptance
/// checklist plus the task index. `loose` keeps the older spec-issue-checklist exception, valid only
/// when the project recorded that choice (`references/31-docs-reference.md` §4,
/// `references/22-parallel-work.md` §1d). A missing key is a warning until `/crafty` adds it.
pub(crate) fn check_hierarchy(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    if cfg_falsy(cfg) {
        return;
    }
    let model = match get(cfg, "hierarchy") {
        None => {
            report.warn(
                ".crafty.json",
                "hierarchy.model is missing: add `\"hierarchy\": {\"model\": \"strict\"}` (the default) so the milestone/task-issue model is recorded (references/31-docs-reference.md §4)",
            );
            return;
        }
        Some(Value::Object(object)) => match object.get("model") {
            Some(Value::String(text)) if !py_strip(text).is_empty() => py_strip(text).to_string(),
            _ => {
                report.error(
                    ".crafty.json",
                    "hierarchy.model is missing or not a non-empty string: write `\"hierarchy\": {\"model\": \"strict\"}` (or \"loose\") (references/31-docs-reference.md §4)",
                );
                return;
            }
        },
        Some(_) => {
            report.error(
                ".crafty.json",
                "hierarchy.model is missing: `hierarchy` must be an object with a `model` key (references/31-docs-reference.md §4)",
            );
            return;
        }
    };
    if model != "strict" && model != "loose" {
        report.error(
            ".crafty.json",
            format!(
                "hierarchy.model is {model:?}: write \"strict\" (default) or \"loose\" (references/31-docs-reference.md §4)"
            ),
        );
        return;
    }
    if model == "strict" {
        check_roadmap_milestone_column(report, root);
    }
}

/// Under `hierarchy.model: strict` the roadmap's milestone column must name the host milestone, not
/// an issue number. Heuristic over Markdown tables whose header names a milestone column; a warning,
/// not a gate, because the roadmap's table shape is project content.
fn check_roadmap_milestone_column(report: &mut Report, root: &Path) {
    let path = root.join("ROADMAP.md");
    let Some(text) = read_text(&path) else {
        return;
    };
    let mut column: Option<usize> = None;
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if !trimmed.starts_with('|') {
            column = None;
            continue;
        }
        let cells: Vec<String> = trimmed
            .trim_matches('|')
            .split('|')
            .map(|cell| cell.trim().to_string())
            .collect();
        let separator = cells.iter().all(|cell| {
            !cell.is_empty()
                && cell
                    .chars()
                    .all(|character| matches!(character, '-' | ':' | ' '))
        });
        if separator {
            continue;
        }
        match column {
            None => {
                column = cells.iter().position(|cell| {
                    let lower = cell.to_lowercase();
                    lower.contains("milestone") || lower.contains("里程碑")
                });
            }
            Some(position) => {
                let Some(cell) = cells.get(position) else {
                    continue;
                };
                if let Some(number) = issue_reference(cell) {
                    report.warn(
                        "ROADMAP.md",
                        format!(
                            "line {}: the milestone column cites issue #{number} instead of a milestone name (hierarchy.model=strict: the host milestone object is the milestone; a milestone holds its tasks as issues)",
                            index + 1
                        ),
                    );
                    break;
                }
            }
        }
    }
}

/// The `#<digits>` an issue reference in a milestone-column cell carries (backticks ignored).
fn issue_reference(cell: &str) -> Option<String> {
    let cleaned = cell.replace('`', "");
    let characters: Vec<char> = cleaned.chars().collect();
    let mut index = 0;
    while index < characters.len() {
        if characters[index] != '#' {
            index += 1;
            continue;
        }
        let mut cursor = index + 1;
        let start = cursor;
        while cursor < characters.len() && characters[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if cursor > start {
            return Some(characters[start..cursor].iter().collect());
        }
        index += 1;
    }
    None
}

// --------------------------------------------------------------------------- 11/12. quality + coverage

/// Python `check_quality`.
pub(crate) fn check_quality(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let quality_rel = docs_paths(cfg).quality;
    if quality_rel.is_empty() {
        return;
    }
    let path = root.join(&quality_rel);
    if !path.is_file() {
        report.warn(
            quality_rel,
            "no quality spec: the definition of done has no home",
        );
        return;
    }
    let text = read_text(&path).unwrap_or_default().to_lowercase();
    let mut missing: Vec<&str> = Vec::new();
    if !text.contains("oracle") {
        missing.push("oracle independence");
    }
    if !text.contains("evidence") && !text.contains("证据") {
        missing.push("evidence commands");
    }
    if !text.contains("unverified") && !text.contains("未验证") {
        missing.push("the unverified list");
    }
    if !missing.is_empty() {
        report.warn(
            quality_rel,
            format!(
                "quality spec does not state {}: a definition of done without them is prose (references/25-claims-and-proofs.md)",
                missing.join(", ")
            ),
        );
    }
}

/// Python `check_coverage`.
pub(crate) fn check_coverage(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let path_rel = docs_paths(cfg).coverage;
    if path_rel.is_empty() {
        return;
    }
    let path = root.join(&path_rel);
    if !path.is_file() {
        report.warn(
            path_rel,
            "no coverage inventory: the risk surfaces (assets/boundaries/contract forms) are not enumerated (references/27-coverage.md)",
        );
        return;
    }
    let mut counts = CoverageCounts::default();
    for line in super::text::python_splitlines(&read_text(&path).unwrap_or_default()) {
        let line = py_strip(line);
        if !line.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = strip_chars(line, "|").split('|').map(py_strip).collect();
        if cells.len() < 5 {
            continue;
        }
        if cells
            .iter()
            .all(|cell| separator_row_cell(&cell.replace(' ', "")))
        {
            continue;
        }
        if COVERAGE_HEADERS.contains(&cells[0].to_lowercase().as_str())
            || cells[2].to_lowercase() == "层"
            || cells[2].to_lowercase() == "tier"
        {
            continue;
        }
        counts.rows += 1;
        let surface = cells[0];
        let tier_cell = cells[2].to_lowercase();
        let detector = cells[3];
        let note = cells[4];
        if tier_cell.starts_with("accept") {
            counts.accept += 1;
            let reason = match tier_cell.split_once(':') {
                Some((_, reason)) => py_strip(reason).to_string(),
                None => py_strip(if !detector.is_empty() { detector } else { note }).to_string(),
            };
            if reason.is_empty() {
                report.warn(
                    &path_rel,
                    format!(
                        "coverage row {} accepts the risk without a reason",
                        crate::pyjson::py_str_repr(surface)
                    ),
                );
            }
            continue;
        }
        if !COVERAGE_TIERS.contains(&tier_cell.as_str()) {
            counts.unclassified += 1;
            report.warn(
                &path_rel,
                format!(
                    "coverage row {} has no tier: classify it `check`/`deny`/`declare`/`judge` or write `accept: <reason>`",
                    crate::pyjson::py_str_repr(surface)
                ),
            );
            continue;
        }
        counts.increment(&tier_cell);
        if detector.is_empty() {
            report.warn(
                &path_rel,
                format!(
                    "coverage row {} names no detector or review step",
                    crate::pyjson::py_str_repr(surface)
                ),
            );
            continue;
        }
        if tier_cell == "check" {
            let commands = code_spans(detector);
            if commands.is_empty() {
                report.warn(
                    &path_rel,
                    format!(
                        "coverage row {} is `check` but names no command",
                        crate::pyjson::py_str_repr(surface)
                    ),
                );
            } else if !commands
                .iter()
                .any(|command| config::command_resolves(root, command, cfg) == Some(true))
            {
                report.warn(
                    &path_rel,
                    format!(
                        "coverage row {} is `check` but none of its commands resolves here",
                        crate::pyjson::py_str_repr(surface)
                    ),
                );
            }
        }
    }
    if counts.rows == 0 {
        report.warn(
            &path_rel,
            "the coverage inventory has no rows: enumerate the assets, boundaries and contract surfaces (references/27-coverage.md)",
        );
    }
    let mut entries = vec![
        ("rows".to_string(), Json::int(counts.rows)),
        ("check".to_string(), Json::int(counts.check)),
        ("deny".to_string(), Json::int(counts.deny)),
        ("declare".to_string(), Json::int(counts.declare)),
        ("judge".to_string(), Json::int(counts.judge)),
        ("accept".to_string(), Json::int(counts.accept)),
        ("unclassified".to_string(), Json::int(counts.unclassified)),
    ];
    let coverage_cfg = get_object(cfg, "coverage");
    if let Some(coverage_cfg) = coverage_cfg {
        let command = py_strip(&str_or_empty(coverage_cfg.get("surfaces_command"))).to_string();
        let ledger_rel = py_strip(&str_or_empty(coverage_cfg.get("surfaces_ledger"))).to_string();
        if !command.is_empty() || !ledger_rel.is_empty() {
            if !command.is_empty() && config::command_resolves(root, &command, cfg) != Some(true) {
                report.warn(
                    ".crafty.json",
                    format!(
                        "coverage.surfaces_command `{command}` cannot be verified here: cite a package script, a make/just target, a configured `checks` command or an existing script path"
                    ),
                );
            }
            if ledger_rel.is_empty() {
                report.warn(
                    ".crafty.json",
                    "coverage.surfaces_command is set without surfaces_ledger: a new surface can enter unnoticed",
                );
            } else {
                let ledger_path = root.join(&ledger_rel);
                if !ledger_path.is_file() {
                    report.warn(
                        &ledger_rel,
                        "surface ledger is missing: record every changeable surface with `covered_by:`",
                    );
                } else {
                    let mut surface_entries = 0usize;
                    let mut accepted = 0usize;
                    for line in
                        super::text::python_splitlines(&read_text(&ledger_path).unwrap_or_default())
                    {
                        let line = py_strip(line);
                        if line.is_empty() || line.starts_with('#') {
                            continue;
                        }
                        surface_entries += 1;
                        let Some((_, remainder)) = line.split_once("covered_by:") else {
                            report.warn(
                                &ledger_rel,
                                format!(
                                    "surface entry has no `covered_by:`: {}",
                                    slice_chars(line, 60)
                                ),
                            );
                            continue;
                        };
                        let reference = py_strip(remainder);
                        if reference.is_empty() {
                            report.warn(
                                &ledger_rel,
                                format!(
                                    "surface entry has an empty `covered_by:`: {}",
                                    slice_chars(line, 60)
                                ),
                            );
                        } else if reference.to_lowercase().starts_with("accept") {
                            accepted += 1;
                            let reason = reference
                                .split_once(':')
                                .map(|(_, reason)| py_strip(reason))
                                .unwrap_or("");
                            if reason.is_empty() {
                                report.warn(
                                    &ledger_rel,
                                    format!(
                                        "surface entry accepts the surface without a reason: {}",
                                        slice_chars(line, 60)
                                    ),
                                );
                            }
                        }
                    }
                    entries.push(("surfaces".to_string(), Json::int(surface_entries)));
                    entries.push(("surfaces_accepted".to_string(), Json::int(accepted)));
                }
            }
        }
    }
    report.info_set("coverage", Json::Object(entries));
}

#[derive(Debug, Default)]
struct CoverageCounts {
    rows: usize,
    check: usize,
    deny: usize,
    declare: usize,
    judge: usize,
    accept: usize,
    unclassified: usize,
}

impl CoverageCounts {
    fn increment(&mut self, tier: &str) {
        match tier {
            "check" => self.check += 1,
            "deny" => self.deny += 1,
            "declare" => self.declare += 1,
            "judge" => self.judge += 1,
            _ => {}
        }
    }
}

/// Python `all(re.fullmatch(r":?-{2,}:?", cell.replace(" ", "")))`.
fn separator_row_cell(value: &str) -> bool {
    let trimmed = value.strip_prefix(':').unwrap_or(value);
    let trimmed = trimmed.strip_suffix(':').unwrap_or(trimmed);
    trimmed.len() >= 2 && trimmed.chars().all(|character| character == '-')
}

// --------------------------------------------------------------------------- 13/14. records + ledgers

/// Python `check_records`.
pub(crate) fn check_records(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let records = get_object(cfg, "records");
    let mut counts = [("changes", 0usize), ("receipts", 0usize)];
    if let Some(records) = records {
        let changes_rel = py_strip(&str_or_empty(records.get("changes"))).to_string();
        let changes_rel = strip_chars(&changes_rel, "/");
        if !changes_rel.is_empty() {
            let changes_dir = root.join(changes_rel);
            if !changes_dir.is_dir() {
                report.warn(
                    ".crafty.json",
                    format!(
                        "records.changes {} does not exist: create it or drop the key",
                        crate::pyjson::py_str_repr(changes_rel)
                    ),
                );
            } else {
                for name in sorted_listdir(&changes_dir) {
                    if !name.ends_with(".md") || name.to_lowercase() == "readme.md" {
                        continue;
                    }
                    let path = format!("{changes_rel}/{name}");
                    let text = read_text(&changes_dir.join(&name)).unwrap_or_default();
                    let Some(fields) = front_matter(&text) else {
                        report.error(
                            &path,
                            "no front matter: a change record needs `scope` (docs/service/host), `status` and `date`",
                        );
                        continue;
                    };
                    counts[0].1 += 1;
                    let raw_scope = super::text::field(&fields, "scope").unwrap_or("");
                    let scope = raw_scope.to_lowercase();
                    let status = super::text::field(&fields, "status")
                        .unwrap_or("")
                        .to_lowercase();
                    if !CHANGE_SCOPES.contains(&scope.as_str()) {
                        report.error(
                            &path,
                            format!(
                                "`scope: {}` is not docs/service/host: change grading decides who must confirm",
                                if scope.is_empty() { "?" } else { &scope }
                            ),
                        );
                    }
                    if !CHANGE_STATUSES.contains(&status.as_str()) {
                        report.error(
                            &path,
                            format!(
                                "`status: {}` is not planned/in-progress/done/abandoned",
                                if status.is_empty() { "?" } else { &status }
                            ),
                        );
                    }
                    if py_strip(super::text::field(&fields, "date").unwrap_or("")).is_empty() {
                        report.warn(
                            &path,
                            "no `date:`: a change record without a date cannot be audited",
                        );
                    }
                    if scope == "host" && status != "abandoned" {
                        for (label, keywords) in [
                            ("影响面/impact", vec![("影响面", false), ("impact", true)]),
                            ("回滚/rollback", vec![("回滚", false), ("rollback", true)]),
                            (
                                "验证/verification",
                                vec![("验证", false), ("verification", true)],
                            ),
                        ] {
                            if !heading_contains_any(&text, &keywords) {
                                report.error(
                                    &path,
                                    format!(
                                        "host-scope change record has no `{label}` section: a host change without impact, rollback and verification must not proceed"
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
        let receipts_rel = py_strip(&str_or_empty(records.get("receipts"))).to_string();
        let receipts_rel = strip_chars(&receipts_rel, "/");
        if !receipts_rel.is_empty() {
            let receipts_dir = root.join(receipts_rel);
            if !receipts_dir.is_dir() {
                report.warn(
                    ".crafty.json",
                    format!(
                        "records.receipts {} does not exist: create it or drop the key",
                        crate::pyjson::py_str_repr(receipts_rel)
                    ),
                );
            } else {
                for name in sorted_listdir(&receipts_dir) {
                    if !name.ends_with(".md") || name.to_lowercase() == "readme.md" {
                        continue;
                    }
                    let path = format!("{receipts_rel}/{name}");
                    let text = read_text(&receipts_dir.join(&name)).unwrap_or_default();
                    if !is_receipt_name(&name) {
                        report.error(
                            &path,
                            "receipt name must be `YYYY-MM-DD-<slug>.md`: a receipt is frozen once written, the date is its ordering key",
                        );
                        continue;
                    }
                    counts[1].1 += 1;
                    let fields = front_matter(&text).unwrap_or_default();
                    let date = py_strip(super::text::field(&fields, "date").unwrap_or(""));
                    if date.is_empty() {
                        report.error(
                            &path,
                            "no `date:` front matter: copy the date from the filename",
                        );
                    } else if date != &name[..10] {
                        report.error(
                            &path,
                            format!(
                                "front matter date {} does not match the filename date {}",
                                crate::pyjson::py_str_repr(date),
                                crate::pyjson::py_str_repr(&name[..10])
                            ),
                        );
                    }
                    let status = super::text::field(&fields, "status")
                        .unwrap_or("")
                        .to_lowercase();
                    if status != "frozen" {
                        report.warn(
                            &path,
                            "receipts are frozen once written: add `status: frozen`",
                        );
                    }
                    if !receipt_has_evidence(&text) {
                        report.warn(
                            &path,
                            "receipt names no evidence/command line: a receipt that does not say what ran is not proof",
                        );
                    }
                }
            }
        }
    }
    report.info_set(
        "records",
        Json::Object(vec![
            ("changes".to_string(), Json::int(counts[0].1)),
            ("receipts".to_string(), Json::int(counts[1].1)),
        ]),
    );
}

/// Byte offset of `needle` in `haystack`, ASCII-case-insensitively.
///
/// The match must start on an ASCII byte (a UTF-8 char boundary), so the returned offset can index
/// the original string. `İ` (U+0130) lowercases to two code points, so a lowercased copy's offsets
/// never index the original; only ASCII-insensitive matching is safe for the ASCII keywords.
fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let needle_bytes = needle.as_bytes();
    if needle_bytes.is_empty() {
        return Some(0);
    }
    let haystack_bytes = haystack.as_bytes();
    if needle_bytes.len() > haystack_bytes.len() {
        return None;
    }
    (0..=haystack_bytes.len() - needle_bytes.len()).find(|start| {
        haystack_bytes[*start..*start + needle_bytes.len()].eq_ignore_ascii_case(needle_bytes)
    })
}

/// Python `re.search(r"(?im)^#{1,4}\s*.{0,40}(影响面|impact)")` and friends.
fn heading_contains_any(text: &str, keywords: &[(&str, bool)]) -> bool {
    for line in super::text::python_splitlines(text) {
        let characters: Vec<char> = line.chars().collect();
        let mut hashes = 0;
        while characters.get(hashes) == Some(&'#') {
            hashes += 1;
        }
        if hashes == 0 {
            continue;
        }
        for (keyword, case_insensitive) in keywords {
            // ASCII keywords match case-insensitively without building a lowercased copy; non-ASCII
            // keywords (the Chinese section names) are matched exactly.
            let position = if *case_insensitive && keyword.is_ascii() {
                find_ascii_case_insensitive(line, keyword)
            } else {
                line.find(keyword)
            };
            let Some(position) = position else {
                continue;
            };
            let char_position = line[..position].chars().count();
            for count in 1..=4usize.min(hashes) {
                let mut whitespace = count;
                while characters
                    .get(whitespace)
                    .copied()
                    .is_some_and(crate::pyjson::python_isspace)
                {
                    whitespace += 1;
                }
                if char_position >= count && char_position - count <= whitespace - count + 40 {
                    return true;
                }
            }
        }
    }
    false
}

/// Python receipt evidence regex: `^(证据|evidence|命令|command)\s*[:：]` or a heading with the word.
fn receipt_has_evidence(text: &str) -> bool {
    for line in super::text::python_splitlines(text) {
        for word in ["证据", "命令"] {
            if let Some(rest) = line.strip_prefix(word) {
                let rest = rest.trim_start_matches(crate::pyjson::python_isspace);
                if rest.starts_with(':') || rest.starts_with('：') {
                    return true;
                }
            }
        }
        let lower = line.to_lowercase();
        for word in ["evidence", "command"] {
            if let Some(rest) = lower.strip_prefix(word) {
                let rest = rest.trim_start_matches(crate::pyjson::python_isspace);
                if rest.starts_with(':') || rest.starts_with('：') {
                    return true;
                }
            }
        }
        if heading_contains_any(
            line,
            &[
                ("证据", false),
                ("evidence", true),
                ("命令", false),
                ("command", true),
            ],
        ) {
            return true;
        }
    }
    false
}

/// A quarantine entry's issue reference: `#12`, a ticket URL, or an `issues/12` path.
fn is_issue_ref(token: &str) -> bool {
    let token = token.trim_matches(|character: char| {
        matches!(
            character,
            ',' | ';' | '(' | ')' | '[' | ']' | '"' | '\'' | '`'
        )
    });
    if let Some(rest) = token.strip_prefix('#') {
        return !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit());
    }
    if token.contains("://") {
        return true;
    }
    match token.find("issues/") {
        Some(position) => {
            token[position + "issues/".len()..]
                .chars()
                .take_while(|character| character.is_ascii_digit())
                .count()
                > 0
        }
        None => false,
    }
}

/// Python `check_ledgers`.
pub(crate) fn check_ledgers(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let Some(ledgers) = get_object(cfg, "ledgers") else {
        return;
    };
    let expiry = match ledgers.get("expiry_days").filter(|value| truthy(value)) {
        Some(value) => super::text::py_int(value).unwrap_or(14),
        None => 14,
    };
    let today = config::today();
    for kind in ["known_failing", "quarantined"] {
        let relative = py_strip(&str_or_empty(ledgers.get(kind))).to_string();
        if relative.is_empty() {
            continue;
        }
        let full = root.join(&relative);
        if !full.is_file() {
            report.warn(
                ".crafty.json",
                format!(
                    "ledgers.{kind} names {}, which does not exist",
                    crate::pyjson::py_str_repr(&relative)
                ),
            );
            continue;
        }
        let mut seen: HashSet<String> = HashSet::new();
        for (lineno, raw) in super::text::python_splitlines(&read_text(&full).unwrap_or_default())
            .into_iter()
            .enumerate()
        {
            let line = py_strip(raw);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some(test_id) = line.split_whitespace().next() else {
                continue;
            };
            if seen.contains(test_id) {
                report.error(
                    &relative,
                    format!(
                        "duplicate ledger entry {} on line {}",
                        crate::pyjson::py_str_repr(test_id),
                        lineno + 1
                    ),
                );
                continue;
            }
            seen.insert(test_id.to_string());
            if kind == "known_failing" {
                if line.split_whitespace().count() < 2 {
                    report.warn(
                        &relative,
                        format!("{test_id}: a known-failing entry needs a reason and an owner"),
                    );
                }
                continue;
            }
            let dates = ledger_dates(line);
            let Some(last) = dates.last() else {
                report.error(
                    &relative,
                    format!("{test_id}: a quarantined entry needs `<id> <issue> <YYYY-MM-DD>`"),
                );
                continue;
            };
            let Some(entry_date) = parse_iso_date(last) else {
                report.error(
                    &relative,
                    format!("{test_id}: date {last} is not a calendar date"),
                );
                continue;
            };
            // Contract item 21: `<id> <issue> <YYYY-MM-DD>`; the issue reference must sit before
            // the (last) date, so a bare date cannot satisfy the entry.
            let tokens: Vec<&str> = line.split_whitespace().collect();
            let date_index = tokens
                .iter()
                .rposition(|token| token.contains(last.as_str()))
                .unwrap_or(tokens.len());
            let has_issue = date_index > 1
                && tokens[1..date_index]
                    .iter()
                    .any(|token| is_issue_ref(token));
            if !has_issue {
                report.error(
                    &relative,
                    format!("{test_id}: a quarantined entry needs `<id> <issue> <YYYY-MM-DD>`"),
                );
                continue;
            }
            let age = days_between(today, entry_date);
            if age > expiry {
                report.error(
                    &relative,
                    format!(
                        "{test_id}: quarantine expired ({age} days, limit {expiry}): fix the test and remove the line"
                    ),
                );
            }
        }
    }
}

// --------------------------------------------------------------------------- 15. evidence command

/// Python `check_evidence_command`.
pub(crate) fn check_evidence_command(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let Some(checks) = checks_object(cfg) else {
        return;
    };
    let command = py_strip(&str_or_empty(checks.get("evidence"))).to_string();
    if !command.is_empty() && config::command_resolves(root, &command, cfg) != Some(true) {
        report.warn(
            ".crafty.json",
            format!(
                "checks.evidence `{command}` cannot be verified here: cite a package script, a make/just target, a configured checks command or an existing script path"
            ),
        );
    }
}

// --------------------------------------------------------------------------- 16. citations

/// Python `check_citations`.
pub(crate) fn check_citations(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let planned: Vec<String> = iter_values(get(cfg, "planned_paths"))
        .iter()
        .map(python_str_value)
        .collect();
    let mut planned_hits = 0usize;
    let runtime = config::runtime_paths(cfg);
    let mut runtime_hits = 0usize;
    if let Some(docs) = get_object(cfg, "docs") {
        {
            let entries = iter_values(docs.get("runtime_paths"));
            for entry in &entries {
                if let Value::String(text) = entry {
                    let stripped = py_strip(text);
                    if stripped.starts_with('/') || stripped.starts_with('~') {
                        report.warn(
                                ".crafty.json",
                                format!(
                                    "docs.runtime_paths entry {} is absolute: record a repository-relative prefix",
                                    crate::pyjson::py_str_repr(text)
                                ),
                            );
                    }
                }
            }
            for entry in &entries {
                if let Value::String(text) = entry {
                    if text.contains("..") {
                        report.warn(
                                ".crafty.json",
                                format!(
                                    "docs.runtime_paths entry {} escapes the repository: record a prefix inside it",
                                    crate::pyjson::py_str_repr(text)
                                ),
                            );
                    }
                }
            }
        }
    }
    for entry in &planned {
        if root.join(entry.trim_end_matches('/')).exists() {
            report.warn(
                ".crafty.json",
                format!(
                    "planned_paths entry {} exists now: remove it from the list",
                    crate::pyjson::py_str_repr(entry)
                ),
            );
        }
    }
    let tracked: HashSet<String> = tracked_files(root).into_iter().collect();
    for doc in config::framework_docs(root, cfg) {
        let Some(text) = read_text(&root.join(&doc)) else {
            continue;
        };
        for mention in mentions_in(&text) {
            let Some(missing) = resolve_mention(&doc, &mention, root, &tracked) else {
                continue;
            };
            if planned.iter().any(|path| {
                format!("{missing}/").starts_with(&format!("{}/", path.trim_end_matches('/')))
            }) {
                planned_hits += 1;
                continue;
            }
            if runtime.iter().any(|path| {
                missing == path.trim_end_matches('/')
                    || format!("{missing}/").starts_with(path.as_str())
            }) {
                runtime_hits += 1;
                continue;
            }
            report.error(&doc, format!("`{mention}` does not exist"));
        }
    }
    if planned_hits > 0 {
        report.info_set("planned_citations", Json::int(planned_hits));
    }
    if runtime_hits > 0 {
        report.info_set("runtime_citations", Json::int(runtime_hits));
    }
}

// --------------------------------------------------------------------------- 17. commands

/// Python `check_commands`.
pub(crate) fn check_commands(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let scripts = config::manifest_scripts(root);
    let targets = config::make_targets(root);
    let recipes = config::just_recipes(root);
    let mut files: Vec<String> = vec![AGENTS_FILE.to_string(), format!("{SKILLS_DIR}/README.md")];
    if root.join("CONTRIBUTING.md").is_file() {
        files.push("CONTRIBUTING.md".to_string());
    }
    let spec_tree = docs_paths(cfg).spec_tree;
    if !spec_tree.is_empty() {
        let spec_root = root.join(&spec_tree);
        if spec_root.is_dir() {
            walk_spec_tree(&spec_root, root, &mut files);
        }
    }
    let skills_root = root.join(SKILLS_DIR);
    if skills_root.is_dir() {
        for name in sorted_listdir(&skills_root) {
            if skills_root.join(&name).join("SKILL.md").is_file() {
                files.push(format!("{SKILLS_DIR}/{name}/SKILL.md"));
            }
        }
    }
    for doc in files {
        let Some(text) = read_text(&root.join(&doc)) else {
            continue;
        };
        let mut spans: Vec<&str> = Vec::new();
        for (line, in_fence) in strip_fences(&text) {
            if !in_fence {
                spans.extend(code_spans(line));
            }
        }
        for span in spans {
            for name in crate::check::text::package_script_mentions(span) {
                if name.starts_with('-') || PM_BUILTINS.contains(&name.as_str()) {
                    continue;
                }
                match &scripts {
                    None => report.warn(
                        &doc,
                        format!("`{name}` cited as a package script but there is no package.json"),
                    ),
                    Some(scripts) => {
                        if !scripts.contains(&name) {
                            let mut sorted = scripts.clone();
                            sorted.sort();
                            let rendered: Vec<String> = sorted
                                .iter()
                                .map(|name| crate::pyjson::py_str_repr(name))
                                .collect();
                            report.error(
                                &doc,
                                format!(
                                    "`npm run {name}`: no script {} in package.json ([{}])",
                                    crate::pyjson::py_str_repr(&name),
                                    rendered.join(", ")
                                ),
                            );
                        }
                    }
                }
            }
            for name in crate::check::text::make_target_mentions(span) {
                if targets.is_none() || MAKE_NOISE.contains(&name.as_str()) {
                    continue;
                }
                if targets
                    .as_ref()
                    .is_some_and(|targets| !targets.contains(&name))
                {
                    report.error(&doc, format!("`make {name}`: no such Makefile target"));
                }
            }
            for name in crate::check::text::just_recipe_mentions(span) {
                let Some(recipes) = &recipes else {
                    continue;
                };
                if !recipes.contains(&name) {
                    report.error(&doc, format!("`just {name}`: no such recipe in justfile"));
                }
            }
        }
    }
}

/// Python `os.walk(spec_root)` collecting Markdown files (dirs filtered, files sorted).
fn walk_spec_tree(spec_root: &Path, root: &Path, files: &mut Vec<String>) {
    fn recurse(current: &Path, root: &Path, files: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(current) else {
            return;
        };
        let mut names = Vec::new();
        let mut directories = Vec::new();
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if file_type.is_dir() {
                if !config::SKIP_DIRS.contains(&name.as_str()) {
                    directories.push(entry.path());
                }
            } else {
                names.push(name);
            }
        }
        names.sort();
        for name in names {
            if name.ends_with(".md") {
                files.push(rel(root, &current.join(name)));
            }
        }
        for directory in directories {
            recurse(&directory, root, files);
        }
    }
    recurse(spec_root, root, files);
}

// --------------------------------------------------------------------------- 18. indexes

/// Python `check_index`.
pub(crate) fn check_index(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let paths = docs_paths(cfg);
    for (tree, index) in [
        (&paths.spec_tree, &paths.spec_index),
        (&paths.reference_tree, &paths.reference_index),
    ] {
        if tree.is_empty() || !root.join(tree).is_dir() {
            continue;
        }
        let index_path = root.join(index);
        if !index_path.is_file() {
            report.warn(index, "index is missing");
            continue;
        }
        if !index.starts_with(&format!("{tree}/")) {
            report
                .info_array("external_indexes")
                .push(Json::String(index.clone()));
            continue;
        }
        let text = read_text(&index_path).unwrap_or_default();
        for path in index_files(root, tree, tree == &paths.spec_tree) {
            let short = &path[tree.len() + 1..];
            if !text.contains(short) && !text.contains(&path) {
                report.error(index, format!("{path} is not listed in the index"));
            }
        }
    }
}

/// Python `index_files(root, folder, skip_decisions)`.
fn index_files(root: &Path, folder: &str, skip_decisions: bool) -> Vec<String> {
    fn recurse(current: &Path, root: &Path, skip_decisions: bool, found: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(current) else {
            return;
        };
        let mut directories = Vec::new();
        let mut names = Vec::new();
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if file_type.is_dir() {
                if config::SKIP_DIRS.contains(&name.as_str()) || name == "archive" {
                    continue;
                }
                if skip_decisions && name == "decisions" {
                    continue;
                }
                directories.push((name, entry.path()));
            } else {
                names.push(name);
            }
        }
        directories.sort_by(|left, right| left.0.cmp(&right.0));
        names.sort();
        for name in names {
            if name.ends_with(".md") && name != "README.md" {
                found.push(rel(root, &current.join(name)));
            }
        }
        for (_, directory) in directories {
            recurse(&directory, root, skip_decisions, found);
        }
    }
    let mut found = Vec::new();
    let base = root.join(folder);
    if base.is_dir() {
        recurse(&base, root, skip_decisions, &mut found);
    }
    found
}

// --------------------------------------------------------------------------- 19/20. authority + decisions

/// Python `check_authority`.
pub(crate) fn check_authority(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let paths = docs_paths(cfg);
    if paths.spec_tree.is_empty() || paths.spec_index.is_empty() {
        return;
    }
    if !root.join(&paths.spec_tree).is_dir() {
        return;
    }
    let Some(text) = read_text(&root.join(&paths.spec_index)) else {
        return;
    };
    let Some((start, end)) = super::text::authority_heading(&text) else {
        report.warn(
            &paths.spec_index,
            "no authority-order section (`## 权威顺序` / `## Authority order`): readers cannot tell which document wins, or that `docs/reference/` never outranks the spec (references/30-docs-spec.md §1)",
        );
        return;
    };
    let _ = start;
    let section = super::text::section_after_heading(&text, end);
    if !section.to_lowercase().contains("reference")
        && !section.contains("参考")
        && !section.contains("解释")
        || !super::text::reference_never_wins(section)
    {
        report.warn(
            &paths.spec_index,
            "the authority-order section does not say `docs/reference/` never outranks the spec: add that line (references/30-docs-spec.md §1)",
        );
    }
}

/// Python `check_decisions`.
pub(crate) fn check_decisions(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let decisions_rel = docs_paths(cfg).decisions;
    if decisions_rel.is_empty() {
        return;
    }
    let decisions = root.join(&decisions_rel);
    if !decisions.is_dir() {
        return;
    }
    let readme = read_text(&decisions.join("README.md"));
    let names: Vec<String> = sorted_listdir(&decisions)
        .into_iter()
        .filter(|name| name.starts_with("ADR-") && name.ends_with(".md"))
        .collect();
    if !names.is_empty() && readme.is_none() {
        report.warn(&decisions_rel, "README.md index is missing");
    }
    for name in &names {
        let path = format!("{decisions_rel}/{name}");
        let text = read_text(&decisions.join(name)).unwrap_or_default();
        if !status_line(&text) {
            report.error(
                &path,
                "no `Status:` line (proposed / accepted / rejected / superseded by ADR-NNNN)",
            );
        }
        if let Some(readme) = &readme {
            if !readme.contains(name) {
                report.error(
                    format!("{decisions_rel}/README.md"),
                    format!("{name} is not listed"),
                );
            }
        }
    }
}

/// Python `re.search(r"(?im)^\s*-?\s*status\s*:", text)`.
fn status_line(text: &str) -> bool {
    for line in super::text::python_splitlines(text) {
        let characters: Vec<char> = line.chars().collect();
        let mut index = skip_ws(&characters, 0);
        if characters.get(index) == Some(&'-') {
            index = skip_ws(&characters, index + 1);
        }
        let rest: String = characters[index..].iter().collect();
        let Some(after) = starts_with_ci(&rest, "status") else {
            continue;
        };
        let mut cursor = index + after;
        cursor = skip_ws(&characters, cursor);
        if characters.get(cursor) == Some(&':') {
            return true;
        }
    }
    false
}

// --------------------------------------------------------------------------- 21. enforcers

/// Python `check_enforcers`.
pub(crate) fn check_enforcers(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let spec_tree = docs_paths(cfg).spec_tree;
    if spec_tree.is_empty() {
        return;
    }
    let base = root.join(&spec_tree);
    if !base.is_dir() {
        report.warn(
            &spec_tree,
            "normative tree is missing: the framework has no specs",
        );
        return;
    }
    let coverage_rel = docs_paths(cfg).coverage;
    walk(&base, &|_, _| true, true, |path, name| {
        if !name.ends_with(".md") || name == "README.md" {
            return;
        }
        let relative = rel(root, path);
        if relative == coverage_rel {
            return;
        }
        let text = read_text(path).unwrap_or_default();
        if crate::check::text::generated_marker(&text) {
            return;
        }
        if !text.contains("Enforced by") && !text.contains("judgment") {
            report.warn(&relative, "no `Enforced by:` line and no `judgment` label");
        }
    });
}

// --------------------------------------------------------------------------- 22. secrets

/// Python `check_secrets`.
pub(crate) fn check_secrets(report: &mut Report, root: &Path) {
    for path in tracked_files(root) {
        if secret_name(&path) {
            report.error(
                &path,
                "looks like a committed secret or signing file: remove it and ignore it",
            );
        } else if secret_warn(&path) {
            if in_test_tree(&path) {
                continue;
            }
            report.warn(
                &path,
                "key-like file tracked: confirm it is a public certificate, not a private key",
            );
        }
    }
}

// --------------------------------------------------------------------------- 23. assets

/// Python `check_assets`.
pub(crate) fn check_assets(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let Some(spec) = get_object(cfg, "assets") else {
        return;
    };
    let roots: Vec<String> = iter_values(spec.get("dirs"))
        .iter()
        .map(python_str_value)
        .collect();
    if roots.is_empty() {
        return;
    }
    let attribution = spec
        .get("attribution")
        .filter(|value| truthy(value))
        .map(python_str_value)
        .unwrap_or_else(|| "ATTRIBUTION.md".to_string());
    let ignore: HashSet<String> = iter_values(spec.get("ignore"))
        .iter()
        .map(python_str_value)
        .collect();
    let Some(table) = read_text(&root.join(&attribution)) else {
        report.error(
            ".crafty.json",
            format!(
                "assets.dirs is set but {attribution} is missing: add the file or drop the config"
            ),
        );
        return;
    };
    let mut rows: HashSet<String> = HashSet::new();
    for line in super::text::python_splitlines(&table) {
        if !line
            .trim_start_matches(crate::pyjson::python_isspace)
            .starts_with('|')
        {
            continue;
        }
        let cells: Vec<String> = strip_chars(py_strip(line), "|")
            .split('|')
            .map(|cell| strip_chars(py_strip(cell), "`").to_string())
            .collect();
        if let Some(first) = cells.first() {
            if !first.is_empty() && first != "path" {
                rows.insert(repo_path(first).to_string());
            }
        }
    }
    for entry in &roots {
        let base = root.join(entry.trim_end_matches('/'));
        if !base.is_dir() {
            report.warn(
                ".crafty.json",
                format!(
                    "assets.dirs entry {} does not exist",
                    crate::pyjson::py_str_repr(entry)
                ),
            );
            continue;
        }
        walk(&base, &|_, _| true, true, |path, name| {
            let relative = rel(root, path);
            if ignore.contains(&relative)
                || name.to_lowercase() == "readme.md"
                || name == ".gitkeep"
            {
                return;
            }
            if !rows.contains(&relative) {
                report.error(
                        &relative,
                        format!(
                            "no row in {attribution}: add `| {relative} | origin/author | licence | date |`"
                        ),
                    );
            }
        });
    }
    let mut sorted_rows: Vec<&String> = rows.iter().collect();
    sorted_rows.sort();
    for row in sorted_rows {
        let in_roots = roots
            .iter()
            .any(|entry| row.starts_with(&format!("{}/", entry.trim_end_matches('/'))));
        if in_roots && !root.join(row).exists() {
            report.warn(
                &attribution,
                format!(
                    "row for {} points at a file that no longer exists",
                    crate::pyjson::py_str_repr(row)
                ),
            );
        }
    }
}

// --------------------------------------------------------------------------- 24. reference tree

/// Python `history_front_matter_kind`.
fn history_front_matter_kind(fields: &[(String, String)]) -> &'static str {
    if !py_strip(super::text::field(fields, "scope").unwrap_or("")).is_empty() {
        return "records";
    }
    if super::text::field(fields, "status")
        .unwrap_or("")
        .to_lowercase()
        == "frozen"
    {
        return "receipts";
    }
    ""
}

/// Python `check_reference`.
pub(crate) fn check_reference(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    // Contract item 27: the checked tree follows `docs.reference_tree`, and an empty value disables
    // the whole section instead of falling back to the default `docs/reference`.
    let tree = docs_paths(cfg).reference_tree;
    if tree.is_empty() {
        return;
    }
    let tree = tree.trim_end_matches('/');
    let base = root.join(tree);
    if !base.is_dir() {
        return;
    }
    let archive_prefix = format!("{tree}/archive");
    let mut counts = ReferenceCounts::default();
    let mut commit_cache: BTreeMap<String, Option<bool>> = BTreeMap::new();
    walk(
        &base,
        &|path, _name| !rel(root, path).starts_with(&archive_prefix),
        true,
        |path, name| {
            if !name.ends_with(".md") || name == "README.md" {
                return;
            }
            let relative = rel(root, path);
            let text = read_text(path).unwrap_or_default();
            let fields = front_matter(&text);
            let Some(fields) = fields else {
                if crate::check::text::generated_marker(&text) {
                    counts.generated += 1;
                    let command = crate::check::text::generated_command(&text);
                    if !command.is_empty()
                        && config::command_resolves(root, &command, cfg) != Some(true)
                    {
                        report.warn(
                            &relative,
                            format!(
                                "`generated by {command}` cannot be verified here: cite a package script, a make/just target, a configured `checks` command or an existing script path"
                            ),
                        );
                    }
                    return;
                }
                counts.missing += 1;
                report.warn(
                    &relative,
                    "no front matter (status/audience/verified) or generated marker",
                );
                return;
            };
            let kind = history_front_matter_kind(&fields);
            if !kind.is_empty() {
                match kind {
                    "records" => counts.records += 1,
                    _ => counts.receipts += 1,
                }
                return;
            }
            if super::text::field(&fields, "generated_by")
                .is_some_and(|value| truthy(&Value::String(value.to_string())))
            {
                counts.generated += 1;
                let command = strip_chars(
                    py_strip(super::text::field(&fields, "generated_by").unwrap_or("")),
                    "`",
                );
                if !command.is_empty() && config::command_resolves(root, command, cfg) != Some(true)
                {
                    report.warn(
                        &relative,
                        format!(
                            "`generated_by: {command}` cannot be verified here: cite a package script, a make/just target, a configured `checks` command or an existing script path"
                        ),
                    );
                }
                return;
            }
            let status = super::text::field(&fields, "status").unwrap_or("");
            match status {
                "current" => counts.current += 1,
                "draft" => counts.draft += 1,
                "stale" => counts.stale += 1,
                "archive" => counts.archive += 1,
                _ => report.warn(
                    &relative,
                    format!(
                        "front matter status {} is not one of current/draft/stale/archive",
                        crate::pyjson::py_str_repr(status)
                    ),
                ),
            }
            let verified_field = super::text::field(&fields, "verified").unwrap_or("");
            let generated = super::text::field(&fields, "generated_by").unwrap_or("");
            if !truthy(&Value::String(verified_field.to_string()))
                && !truthy(&Value::String(generated.to_string()))
            {
                report.warn(
                    &relative,
                    "no `verified:` commit/date: readers cannot judge freshness",
                );
                return;
            }
            let verified = py_strip(verified_field).to_string();
            let Some(date) = verified_value(&verified) else {
                report.warn(
                    &relative,
                    format!(
                        "`verified: {verified}` is not `<commit> <YYYY-MM-DD>`: a freshness marker must be checkable"
                    ),
                );
                return;
            };
            if !is_date_text(&date) || parse_iso_date(&date).is_none() {
                report.warn(
                    &relative,
                    format!("`verified:` date {date} is not a calendar date"),
                );
            }
            let sha = verified.split_whitespace().next().unwrap_or("");
            let known = match commit_cache.get(sha) {
                Some(value) => *value,
                None => {
                    let value = config::known_commit(root, sha);
                    commit_cache.insert(sha.to_string(), value);
                    value
                }
            };
            if known == Some(false) {
                report.warn(
                    &relative,
                    format!(
                        "`verified:` names commit {sha}, which is not in this clone: re-check the claim and record a commit that exists"
                    ),
                );
            }
        },
    );
    report.info_set(
        "reference",
        Json::Object(vec![
            ("current".to_string(), Json::int(counts.current)),
            ("draft".to_string(), Json::int(counts.draft)),
            ("stale".to_string(), Json::int(counts.stale)),
            ("archive".to_string(), Json::int(counts.archive)),
            ("missing".to_string(), Json::int(counts.missing)),
            ("generated".to_string(), Json::int(counts.generated)),
            ("records".to_string(), Json::int(counts.records)),
            ("receipts".to_string(), Json::int(counts.receipts)),
        ]),
    );
}

#[derive(Debug, Default)]
struct ReferenceCounts {
    current: usize,
    draft: usize,
    stale: usize,
    archive: usize,
    missing: usize,
    generated: usize,
    records: usize,
    receipts: usize,
}

// --------------------------------------------------------------------------- 25. reference constraints

/// Python `check_reference_constraints`.
pub(crate) fn check_reference_constraints(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let tree = docs_paths(cfg).reference_tree;
    if tree.is_empty() {
        return;
    }
    let base = root.join(&tree);
    if !base.is_dir() {
        return;
    }
    let history: Vec<String> = match get_object(cfg, "records") {
        Some(records) => ["changes", "receipts"]
            .iter()
            .filter_map(|key| records.get(*key))
            .filter(|value| truthy(value))
            .map(|value| strip_chars(py_strip(&python_str_value(value)), "/").to_string())
            .collect(),
        None => Vec::new(),
    };
    walk(
        &base,
        &|path, _name| !rel(root, path).starts_with(&format!("{tree}/archive")),
        true,
        |path, name| {
            if !name.ends_with(".md") || name == "README.md" {
                return;
            }
            let relative = rel(root, path);
            if history
                .iter()
                .any(|item| relative.starts_with(&format!("{item}/")))
            {
                return;
            }
            let text = read_text(path).unwrap_or_default();
            if crate::check::text::generated_marker(&text) {
                return;
            }
            for (number, line) in super::text::python_splitlines(&text).iter().enumerate() {
                if crate::check::text::constraint_prose(line) {
                    report.warn(
                        &relative,
                        format!(
                            "line {} states an agent-facing constraint in an explanatory tree: constraints belong to `docs/spec/` with an `Enforced by:`; keep this page explanatory and link the spec (references/31-docs-reference.md §3)",
                            number + 1
                        ),
                    );
                    break;
                }
            }
        },
    );
}

// --------------------------------------------------------------------------- 26. claude link

/// Python `check_claude_link`.
pub(crate) fn check_claude_link(report: &mut Report, root: &Path) {
    let link = root.join(config::CLAUDE_LINK);
    let Ok(metadata) = std::fs::symlink_metadata(&link) else {
        return;
    };
    if metadata.file_type().is_symlink() {
        let target = std::fs::read_link(&link)
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if target != "../.agents/skills" {
            report.warn(
                config::CLAUDE_LINK,
                format!(
                    "points to {}, expected '../.agents/skills'",
                    crate::pyjson::py_str_repr(&target)
                ),
            );
        }
    } else if link.is_dir() {
        report.warn(
            ".claude/skills",
            "is a real folder; it should be a link to ../.agents/skills",
        );
    } else {
        let text = py_strip(&read_text(&link).unwrap_or_default()).to_string();
        if text != "../.agents/skills" {
            report.warn(
                ".claude/skills",
                "is a plain file not containing '../.agents/skills'",
            );
        }
    }
}

// --------------------------------------------------------------------------- 27. delivery baseline

/// One baseline entry exists: a plain file must be present; a `dir/**` entry must be a directory
/// with at least one file below it (the toolkit's `src/**` is copied whole, a project that lost the
/// crate source must fail here instead of only when it runs `crafty`).
fn delivery_baseline_present(root: &Path, relative: &str) -> bool {
    let Some(directory) = relative.strip_suffix("/**") else {
        return root.join(relative).is_file();
    };
    fn has_file(directory: &Path) -> bool {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return false;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if has_file(&path) {
                    return true;
                }
            } else {
                return true;
            }
        }
        false
    }
    has_file(&root.join(directory))
}

/// Python `check_delivery_baseline`.
///
/// The completeness baseline is enforced when the tree is a crafty-generated project, i.e. when
/// `.crafty.json` carries a `generation` record (or the older signals `workflow.enabled` /
/// a non-empty `framework_skills` are set). A tree that predates the generation record and has
/// neither signal is an adoption/legacy tree: the baseline cannot be told apart from a project
/// that never had a framework, so it is reported as one visible warning and skipped instead of
/// either failing hard or staying silent (`references/50-enforcement.md` item 37).
pub(crate) fn check_delivery_baseline(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let host = host_lower(cfg);
    if host != "github" && host != "gitea" {
        return;
    }
    let installed = get(cfg, "framework_skills");
    let installed_present = installed.is_some_and(truthy);
    let workflow_enabled =
        truthy_opt(get_object(cfg, "workflow").and_then(|workflow| workflow.get("enabled")));
    // The key's presence is the record: an object, a string and even the empty string all mean
    // "crafty wrote this tree". The value is never truthiness-tested, so a generated project whose
    // `workflow.enabled`/`framework_skills` are missing is still enforced, not skipped.
    let generated = get(cfg, "generation").is_some();
    if !workflow_enabled && !installed_present && !generated {
        report.warn(
            ".crafty.json",
            "delivery baseline completeness is not enforced: .crafty.json has no generation record, workflow.enabled and framework_skills; re-run /crafty refresh to record the generation before this check can enforce the baseline (references/50-enforcement.md item 37)",
        );
        return;
    }
    let baseline: Vec<&str> = if host == "gitea" {
        COMMON_DELIVERY_BASELINE
            .iter()
            .chain(DELIVERY_BASELINE_GITEA.iter())
            .copied()
            .collect()
    } else {
        COMMON_DELIVERY_BASELINE
            .iter()
            .chain(DELIVERY_BASELINE_GITHUB.iter())
            .copied()
            .collect()
    };
    for relative in &baseline {
        if !delivery_baseline_present(root, relative) {
            report.error(
                *relative,
                "delivery baseline file is missing or empty: crafty installs every baseline mechanism; run /crafty refresh (references/76-optional-skills.md, references/40-collab-github.md, references/41-collab-gitea.md)",
            );
        }
    }
    report.info_set("delivery_baseline", Json::int(baseline.len()));
    // Machine-readable expected set for `crafty check --json` (additive to the count above): the
    // exact baseline entries this run compared against, sorted so callers can diff two reports.
    let mut files: Vec<String> = baseline
        .iter()
        .map(|relative| (*relative).to_string())
        .collect();
    files.sort();
    report.info_set("delivery_baseline_files", Json::strings(&files));
}

// --------------------------------------------------------------------------- 28. owner actions

/// Python `check_owner_actions`.
pub(crate) fn check_owner_actions(report: &mut Report, root: &Path) {
    let mut roots: Vec<String> = vec![
        AGENTS_FILE.to_string(),
        "CLAUDE.md".to_string(),
        "docs/spec/workflow.md".to_string(),
    ];
    for base in [
        SKILLS_DIR,
        ".github",
        ".gitea",
        "tools",
        "docs/reference/guides",
        ".githooks",
    ] {
        let top = root.join(base);
        if !top.is_dir() {
            continue;
        }
        walk_sorted_files(&top, root, &mut roots);
    }
    let mut found: Vec<(String, String)> = Vec::new();
    for relative in roots {
        if relative.starts_with("tools/crafty/") {
            continue;
        }
        let path = root.join(&relative);
        if !path.is_file() {
            continue;
        }
        for line in super::text::python_splitlines(&read_text(&path).unwrap_or_default()) {
            if owner_action_line(line) {
                found.push((relative.clone(), slice_chars(py_strip(line), 200)));
            }
        }
    }
    for (relative, line) in found.iter().take(50) {
        report.warn(relative, format!("owner action: {line}"));
    }
    if found.len() > 50 {
        report.warn(
            ".",
            format!(
                "{} more owner action(s) are not listed individually",
                found.len() - 50
            ),
        );
    }
    if !found.is_empty() {
        report.info_set("owner_actions", Json::int(found.len()));
    }
}

/// Python `os.walk` with sorted dirs/files over the owner-action roots.
fn walk_sorted_files(top: &Path, root: &Path, files: &mut Vec<String>) {
    fn recurse(current: &Path, root: &Path, files: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(current) else {
            return;
        };
        let mut directories = Vec::new();
        let mut names = Vec::new();
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if file_type.is_dir() {
                if matches!(name.as_str(), ".git" | "__pycache__" | "node_modules") {
                    continue;
                }
                directories.push((name, entry.path()));
            } else {
                names.push(name);
            }
        }
        directories.sort_by(|left, right| left.0.cmp(&right.0));
        names.sort();
        for name in names {
            files.push(rel(root, &current.join(name)));
        }
        for (_, directory) in directories {
            recurse(&directory, root, files);
        }
    }
    recurse(top, root, files);
}

// --------------------------------------------------------------------------- 29. missing fact lanes

/// Python `check_missing_fact_lanes`.
pub(crate) fn check_missing_fact_lanes(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let host = host_lower(cfg);
    if host != "github" && host != "gitea" {
        return;
    }
    if !truthy_opt(get_object(cfg, "workflow").and_then(|workflow| workflow.get("enabled"))) {
        return;
    }
    let checks = checks_object(cfg).cloned().unwrap_or_default();
    let folder = if host == "github" {
        ".github"
    } else {
        ".gitea"
    };
    let ci = root.join(folder).join("workflows").join("ci.yml");
    let ci_text = read_text(&ci).unwrap_or_default();
    if !ci_text.is_empty() {
        let ci_relative = rel(root, &ci);
        match workflow_lane(&ci_text, "e2e") {
            None => report.error(
                ci_relative,
                "the e2e lane is missing: it is installed for every project (an empty `checks.e2e` is an owner action, never a deleted lane)",
            ),
            Some(lane) => {
                let configured = py_strip(&str_or_empty(checks.get("e2e"))).to_string();
                if configured.is_empty() && !lane.contains("OWNER ACTION:") {
                    report.error(
                        ci_relative,
                        "checks.e2e is empty and the e2e lane has no `OWNER ACTION:` fail-fast: the lane can pass without running anything; fill checks.e2e or generate the owner action inside the e2e job",
                    );
                }
            }
        }
    }
    if host == "gitea" {
        let audit_configured = py_strip(&str_or_empty(checks.get("audit"))).to_string();
        if audit_configured.is_empty() {
            let audit = root
                .join(".gitea")
                .join("workflows")
                .join("dependency-audit.yml");
            let audit_text = read_text(&audit).unwrap_or_default();
            if !audit_text.is_empty() {
                let lane = workflow_lane(&audit_text, "audit").unwrap_or_default();
                if !lane.contains("OWNER ACTION:") {
                    report.error(
                        ".gitea/workflows/dependency-audit.yml",
                        "checks.audit is empty and the audit job has no `OWNER ACTION:` fail-fast: a run can report clean without auditing; fill checks.audit or generate the owner action inside the audit job",
                    );
                }
            }
        }
    }
}

/// Python `re.search(r"(?ms)^\s{2}<lane>:\s*(.*?)(?=^\s{2}\S|\Z)", text)`'s captured group.
fn workflow_lane(text: &str, lane: &str) -> Option<String> {
    let mut offset = 0;
    let mut start = None;
    for line in super::text::python_splitlines(text) {
        let characters: Vec<char> = line.chars().collect();
        if characters.len() >= 2
            && characters[0..2]
                .iter()
                .copied()
                .all(crate::pyjson::python_isspace)
        {
            let rest: String = characters[2..].iter().collect();
            if rest.starts_with(&format!("{lane}:")) {
                start = Some(offset + line_byte_len(&characters[..2]));
                break;
            }
        }
        offset += line.len() + 1;
    }
    let start = start?;
    let after_colon = start + lane.len() + 1;
    let mut cursor = after_colon;
    while let Some(character) = text[cursor..].chars().next() {
        if !crate::pyjson::python_isspace(character) {
            break;
        }
        cursor += character.len_utf8();
    }
    let mut block_end = text.len();
    let mut line_start = cursor;
    for line in super::text::python_splitlines(&text[cursor..]) {
        let characters: Vec<char> = line.chars().collect();
        if characters.len() >= 3
            && characters[0..2]
                .iter()
                .copied()
                .all(crate::pyjson::python_isspace)
            && !crate::pyjson::python_isspace(characters[2])
        {
            block_end = line_start;
            break;
        }
        line_start += line.len() + 1;
    }
    Some(text[cursor..block_end].to_string())
}

fn line_byte_len(characters: &[char]) -> usize {
    characters
        .iter()
        .map(|character| character.len_utf8())
        .sum()
}

// --------------------------------------------------------------------------- 30. CI wiring

/// Python `is_crafty_check_command(text)`: the crate invocation (`crafty check`, the
/// `tools/crafty/crafty` shim, `target/debug/crafty check`). The spelled-out scan mirrors the
/// deleted Python baseline exactly (the crate has no regex dependency); the parity harness compared
/// the resulting warnings byte for byte.
fn is_crafty_check_command(text: &str) -> bool {
    if text.contains("crafty_check") {
        return true;
    }
    for line in super::text::python_splitlines(text) {
        let mut start = 0usize;
        while let Some(offset) = line[start..].find("crafty") {
            let position = start + offset;
            start = position + 1;
            if !boundary_before(line, position) || !boundary_after(line, position + "crafty".len())
            {
                continue;
            }
            let mut search = position + "crafty".len();
            while let Some(check_offset) = line[search..].find("check") {
                let check = search + check_offset;
                search = check + 1;
                if boundary_before(line, check) && boundary_after(line, check + "check".len()) {
                    return true;
                }
            }
        }
    }
    false
}

/// Python `hook_gates(root)`.
fn hook_gates(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for path in tracked_files(root) {
        if !path.starts_with(".githooks/") && !path.starts_with("scripts/") {
            continue;
        }
        if !is_crafty_check_command(&read_text(&root.join(&path)).unwrap_or_default()) {
            continue;
        }
        found.push(path);
    }
    found
}

/// Python `check_ci`.
pub(crate) fn check_ci(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let kind = host_kind(cfg);
    let host = match &kind {
        Value::String(text) => text.to_lowercase(),
        _ => String::new(),
    };
    if !host.is_empty() && host != "github" && host != "gitea" {
        report.warn(
            ".crafty.json",
            format!(
                "hosting.kind {} is not `github` or `gitea`",
                python_repr_value(&kind)
            ),
        );
    }
    let mut found: Vec<String> = Vec::new();
    for folder in [".github/workflows", ".gitea/workflows"] {
        let base = root.join(folder);
        if base.is_dir() {
            for name in sorted_listdir(&base) {
                if name.ends_with(".yml") || name.ends_with(".yaml") {
                    found.push(format!("{folder}/{name}"));
                }
            }
        }
    }
    if host == "gitea" && root.join(".github/workflows").is_dir() {
        report.warn(
            ".crafty.json",
            "hosting.kind is gitea but .github/workflows exists: keep one workflow directory (references/41-collab-gitea.md §9)",
        );
    }
    if host == "github" && root.join(".gitea/workflows").is_dir() {
        report.warn(
            ".crafty.json",
            "hosting.kind is github but .gitea/workflows exists: keep one workflow directory (references/40-collab-github.md §0)",
        );
    }
    if found.is_empty() {
        let hooks = hook_gates(root);
        if !hooks.is_empty() {
            report.info_set("gate_kind", Json::string("hooks"));
            report.info_set("gate_files", Json::strings(&hooks));
            return;
        }
        let unmodelled: Vec<&str> = CI_UNMODELLED
            .iter()
            .filter(|name| root.join(name).is_file())
            .copied()
            .collect();
        if !unmodelled.is_empty() {
            report.info_set("gate_kind", Json::string(unmodelled[0]));
            let rendered: Vec<String> = unmodelled
                .iter()
                .map(|name| crate::pyjson::py_str_repr(name))
                .collect();
            report.warn(
                ".crafty.json",
                format!(
                    "CI host files [{}] are not modelled: confirm the framework gate runs there or in .githooks (references/73-replacement.md §5)",
                    rendered.join(", ")
                ),
            );
            return;
        }
        if host == "github" || host == "gitea" {
            report.warn(
                ".crafty.json",
                format!("hosting is {host} but no workflow files were found: the drift check is not a gate"),
            );
        }
        return;
    }
    let texts: Vec<String> = found
        .iter()
        .map(|path| read_text(&root.join(path)).unwrap_or_default())
        .collect();
    if !texts.iter().any(|text| is_crafty_check_command(text)) {
        let hooks = hook_gates(root);
        if !hooks.is_empty() {
            report.info_set("gate_kind", Json::string("hooks"));
            report.info_set("gate_files", Json::strings(&hooks));
            return;
        }
        report.warn(
            ".crafty.json",
            "no workflow runs `crafty check`: CI does not enforce the framework",
        );
        return;
    }
    if !texts.iter().any(|text| search_pr_declaration_check(text)) {
        report.warn(
            ".crafty.json",
            "no workflow runs the PR declaration check (`crafty check pr`): the PR gate is not wired",
        );
    }
    if !texts.iter().any(|text| search_ci_job(text)) {
        report.warn(
            ".crafty.json",
            "no workflow has a job named `ci`: the aggregate check a branch rule requires is missing",
        );
    }
    if host != "gitea" && !texts.iter().any(|text| text.contains("merge_group")) {
        report.warn(
            ".crafty.json",
            "GitHub workflow has no `merge_group` trigger: enable the merge queue or serialise merges",
        );
    }
}

/// Python `re.search(r"crafty\s+check\s+pr\b", text)`: the crate `crafty check pr` invocation
/// (any prefix, e.g. `cargo run … -- check`). The transitional Python `crafty_check.py pr` spelling
/// died with Phase F4.
fn search_pr_declaration_check(text: &str) -> bool {
    let mut search = 0;
    while let Some(offset) = text[search..].find("crafty") {
        let absolute = search + offset;
        search = absolute + 1;
        if !boundary_after(text, absolute + "crafty".len()) {
            continue;
        }
        let mut cursor = absolute + "crafty".len();
        let whitespace_start = cursor;
        while let Some(character) = text[cursor..].chars().next() {
            if !crate::pyjson::python_isspace(character) {
                break;
            }
            cursor += character.len_utf8();
        }
        if cursor == whitespace_start || !text[cursor..].starts_with("check") {
            continue;
        }
        cursor += "check".len();
        if follows_pr(text, cursor) {
            return true;
        }
    }
    false
}

/// Python `\s+pr\b` after `cursor`.
fn follows_pr(text: &str, cursor: usize) -> bool {
    if !text[cursor..].starts_with(' ') && !text[cursor..].starts_with('\t') {
        return false;
    }
    let mut cursor = cursor;
    let whitespace_start = cursor;
    while let Some(character) = text[cursor..].chars().next() {
        if !crate::pyjson::python_isspace(character) {
            break;
        }
        cursor += character.len_utf8();
    }
    cursor > whitespace_start
        && text[cursor..].starts_with("pr")
        && boundary_after(text, cursor + 2)
}

/// Python `re.search(r"(?m)^\s{2,4}ci:\s*$", text)`.
fn search_ci_job(text: &str) -> bool {
    for line in super::text::python_splitlines(text) {
        let characters: Vec<char> = line.chars().collect();
        let whitespace = characters
            .iter()
            .take_while(|character| crate::pyjson::python_isspace(**character))
            .count();
        let whitespace = whitespace.min(5);
        if !(2..=4).contains(&whitespace) {
            continue;
        }
        let rest: String = characters[whitespace..].iter().collect();
        if rest.starts_with("ci:") {
            let tail: String = characters[whitespace + 3..].iter().collect();
            if tail.chars().all(crate::pyjson::python_isspace) {
                return true;
            }
        }
    }
    false
}

// --------------------------------------------------------------------------- 31. workflow config

/// Python `check_workflow`.
pub(crate) fn check_workflow(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let workflow = get_object(cfg, "workflow").cloned().unwrap_or_default();
    if !workflow.get("enabled").is_some_and(truthy) {
        report.warn(
            ".crafty.json",
            "workflow.enabled is false: refresh /crafty to install the default 2.0 pack",
        );
        return;
    }
    let runtime = get_object(cfg, "agent_runtime")
        .cloned()
        .unwrap_or_default();
    let mode = runtime.get("mode");
    let mode_valid = match mode {
        None => true,
        Some(Value::String(text)) => matches!(text.as_str(), "none" | "actions" | "external"),
        Some(_) => false,
    };
    if !mode_valid {
        report.warn(
            ".crafty.json",
            "agent_runtime.mode is not one of none/actions/external",
        );
    }
    if workflow.get("actors").is_some_and(truthy) {
        report.error(
            ".crafty.json",
            "workflow.actors is legacy per-role bot configuration; crafty 2.19.0 uses the built-in Actions token for every job - remove the actors map",
        );
    }
    if runtime.get("role_secrets").is_some_and(truthy) {
        report.error(
            ".crafty.json",
            "agent_runtime.role_secrets is legacy per-role token configuration; remove it and keep only the provider secret",
        );
    }
    {
        let secrets = iter_values(runtime.get("secrets"));
        for secret in &secrets {
            if let Value::String(secret) = secret {
                if secret.starts_with("CRAFTY_")
                    && secret.ends_with("_TOKEN")
                    && secret != "CRAFTY_AGENT_API_KEY"
                {
                    report.error(
                        ".crafty.json",
                        format!(
                            "agent_runtime.secrets still lists the per-role token {}; remove it",
                            crate::pyjson::py_str_repr(secret)
                        ),
                    );
                }
            }
        }
    }
    let owners: Vec<Value> = iter_values(workflow.get("owners"));
    if owners.is_empty() {
        report.warn(".crafty.json", "workflow.owners is empty");
    }
    for owner in &owners {
        let rendered = python_str_value(owner);
        if rendered.contains("{{") || rendered.contains("}}") {
            report.error(
                ".crafty.json",
                format!(
                    "workflow.owners still contains the template placeholder {}: fill the real owner login",
                    python_repr_value(owner)
                ),
            );
        }
    }
    if workflow.get("provisioned") != Some(&Value::Bool(true)) {
        report.warn(
            ".crafty.json",
            "workflow.provisioned is not true: the host setup (labels, branch protection with required_approvals=0, CRAFTY_AGENT_APPLY) is not recorded — on a Gitea host the next /crafty run provisions it automatically when an instance-admin credential is available and records it; otherwise run `crafty provision --apply` (GitHub) or `crafty provision gitea --apply` (Gitea), then set workflow.provisioned=true",
        );
    }
    if !root.join("tools/crafty/Cargo.toml").is_file() {
        report.warn(
            "tools/crafty/Cargo.toml",
            "workflow.enabled=true but the shipped toolkit crate is missing",
        );
    }
    if !root.join("docs").join("spec").join("workflow.md").is_file() {
        report.warn(
            "docs/spec/workflow.md",
            "workflow.enabled=true but the normative workflow spec is missing",
        );
    }
    let ready_label = get_object(cfg, "hosting")
        .and_then(|hosting| hosting.get("gate_labels"))
        .and_then(|labels| match labels {
            Value::Object(labels) => labels.get("ready"),
            _ => None,
        })
        .filter(|value| truthy(value))
        .map(python_str_value)
        .unwrap_or_default();
    if ready_label == "ready to merge" {
        report.warn(
            ".crafty.json",
            "workflow.enabled=true still maps gate_labels.ready to `ready to merge`; use `stage:merge-pending` or remove it",
        );
    }
    let host = workflow_host(cfg);
    // Gitea provisions labels through `crafty provision gitea` (the crate's label table), so there
    // is no labels file to read; the legacy-label warning only applies to a host pack that ships one.
    let labels_path = if host == "github" {
        root.join(".github").join("labels.md")
    } else {
        root.join(".gitea").join("labels.sh")
    };
    let labels = if labels_path.is_file() {
        read_text(&labels_path).unwrap_or_default()
    } else {
        String::new()
    };
    if !labels.is_empty() && labels.contains("stage:") {
        let legacy = if host == "github" {
            "in progress"
        } else {
            "in-progress"
        };
        let legacy_present =
            labels.contains(&format!("\"{legacy}\"")) || labels.contains(&format!("\n{legacy}|"));
        if legacy_present {
            report.warn(
                rel(root, &labels_path),
                format!(
                    "both `stage:*` and the legacy `{legacy}` label are provisioned; keep one lifecycle"
                ),
            );
        }
    }
    check_label_manifest(report, root, cfg);
    let pr_path = root
        .join(if host == "github" {
            ".github"
        } else {
            ".gitea"
        })
        .join("PULL_REQUEST_TEMPLATE.md");
    if pr_path.is_file() {
        let pr_text = read_text(&pr_path).unwrap_or_default();
        for marker in ["spec", "plan", "risk", "evidence"] {
            if !pr_text.contains(&format!("<!-- crafty:section {marker} -->")) {
                report.warn(
                    rel(root, &pr_path),
                    format!("workflow.enabled=true but the PR template has no `{marker}` section"),
                );
            }
        }
        for declaration in [
            "Fixes #",
            "Spec change:",
            "Evidence:",
            "Spec:",
            "Gate change:",
            "Changes a default:",
        ] {
            if !pr_text.contains(declaration) {
                report.warn(
                    rel(root, &pr_path),
                    format!("PR template lost the English declaration `{declaration}`"),
                );
            }
        }
    }
    let runtime = get_object(cfg, "agent_runtime")
        .cloned()
        .unwrap_or_default();
    let mode = runtime.get("mode").cloned();
    if matches!(&mode, Some(Value::String(text)) if text == "actions") {
        let command = runtime.get("command").filter(|value| truthy(value));
        let command_text = command.map(python_str_value).unwrap_or_default();
        if py_strip(&command_text).is_empty() || command_text == "{{AGENT_CMD}}" {
            report.warn(
                ".crafty.json",
                "agent_runtime.command is empty or still a placeholder",
            );
        }
        if !runtime.get("secrets").is_some_and(truthy) {
            report.warn(
                ".crafty.json",
                "agent_runtime.mode=actions but agent_runtime.secrets is empty",
            );
        }
        let roles: Vec<Value> = iter_values(workflow.get("roles"));
        {
            let runtime_roles = iter_values(runtime.get("roles"));
            for role in &runtime_roles {
                if !roles.contains(role) {
                    report.warn(
                        ".crafty.json",
                        format!(
                            "agent_runtime.roles[{}] is not in workflow.roles",
                            python_repr_value(role)
                        ),
                    );
                }
            }
        }
        let minutes = match runtime.get("max_minutes") {
            None => 30,
            Some(value) => py_int_strict(Some(value)).unwrap_or(0),
        };
        if !(1..=120).contains(&minutes) {
            report.warn(".crafty.json", "agent_runtime.max_minutes must be 1..120");
        }
        let rounds = match runtime.get("max_rounds") {
            None => 2,
            Some(value) => py_int_strict(Some(value)).unwrap_or(-1),
        };
        if !(0..=5).contains(&rounds) {
            report.warn(".crafty.json", "agent_runtime.max_rounds must be 0..5");
        }
        let host = workflow_host(cfg);
        let folder = if host == "github" {
            ".github"
        } else {
            ".gitea"
        };
        let agent = root.join(folder).join("workflows").join("agent.yml");
        let gate = root.join(folder).join("workflows").join("gate.yml");
        if !agent.is_file() {
            report.warn(
                rel(root, &agent),
                "agent_runtime.mode=actions but agent.yml is missing",
            );
        }
        if !gate.is_file() {
            report.warn(
                rel(root, &gate),
                "agent_runtime.mode=actions but gate.yml is missing",
            );
        }
        for path in [&agent, &gate] {
            if !path.is_file() {
                continue;
            }
            let text = read_text(path).unwrap_or_default();
            if search_role_token(&text) {
                report.error(
                    rel(root, path),
                    "workflow still selects a per-role token secret; use the built-in Actions token",
                );
            }
            if !text.contains("gitea.token") && !text.contains("github.token") {
                report.warn(
                    rel(root, path),
                    "workflow does not use the built-in Actions token (gitea.token / github.token)",
                );
            }
        }
        if host == "gitea"
            && !root
                .join("tools")
                .join("crafty")
                .join("Cargo.toml")
                .is_file()
        {
            report.warn(
                "tools/crafty/Cargo.toml",
                "the Gitea agent workflow needs the shipped toolkit (`crafty provision gitea` provisions labels and protection)",
            );
        }
    }
}

/// Python `re.search(r"(?m)(CRAFTY_[A-Z]+_TOKEN|AUTO_MERGE_TOKEN)", text)`.
fn search_role_token(text: &str) -> bool {
    if text.contains("AUTO_MERGE_TOKEN") {
        return true;
    }
    let mut search = 0;
    while let Some(offset) = text[search..].find("CRAFTY_") {
        let absolute = search + offset;
        let mut cursor = absolute + "CRAFTY_".len();
        let letters = cursor;
        while text[cursor..].starts_with(|character: char| character.is_ascii_uppercase()) {
            cursor += 1;
        }
        if cursor > letters && text[cursor..].starts_with("_TOKEN") {
            return true;
        }
        search = absolute + 1;
    }
    false
}

// --------------------------------------------------------------------------- 32. generation state

/// Python repo-mode `check_state` (see `state.rs`).
pub(crate) fn check_state_repo(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    super::state::check_state(report, root, cfg);
}

// --------------------------------------------------------------------------- 33. frameworks

/// Python `check_frameworks`.
pub(crate) fn check_frameworks(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    if cfg_falsy(cfg) {
        return;
    }
    let Some(config_object) = cfg.and_then(|value| value.as_object()) else {
        return;
    };
    let mode = str_or_empty(config_object.get("mode")).to_lowercase();
    if !mode.is_empty() && !VALID_MODES.contains(&mode.as_str()) {
        report.error(
            ".crafty.json",
            format!(
                "mode {} is not one of new/extend/upgrade/replace",
                crate::pyjson::py_str_repr(&mode)
            ),
        );
    }
    let frameworks = match config_object.get("frameworks") {
        Some(value) if truthy(value) => match value {
            Value::Array(items) => items.clone(),
            _ => {
                report.error(
                    ".crafty.json",
                    "frameworks must be a list of {name, mode, decision, archive, paths}",
                );
                return;
            }
        },
        _ => Vec::new(),
    };
    let mut retiring = false;
    for (index, entry) in frameworks.iter().enumerate() {
        let Value::Object(entry) = entry else {
            report.error(
                ".crafty.json",
                format!("frameworks entry {} must be an object", index + 1),
            );
            continue;
        };
        let name = py_strip(
            &entry
                .get("name")
                .filter(|value| truthy(value))
                .map(python_str_value)
                .unwrap_or_default(),
        )
        .to_string();
        if name.is_empty() {
            report.error(
                ".crafty.json",
                format!("frameworks entry {} has no `name`", index + 1),
            );
            continue;
        }
        let entry_mode = entry
            .get("mode")
            .map(|value| python_str_value(value).to_lowercase())
            .unwrap_or_default();
        if !VALID_MODES.contains(&entry_mode.as_str()) {
            report.error(
                ".crafty.json",
                format!(
                    "framework {} has mode {}: use new/extend/upgrade/replace",
                    crate::pyjson::py_str_repr(&name),
                    crate::pyjson::py_str_repr(&entry_mode)
                ),
            );
            continue;
        }
        let decision = py_strip(
            &entry
                .get("decision")
                .filter(|value| truthy(value))
                .map(python_str_value)
                .unwrap_or_default(),
        )
        .to_string();
        let archive = py_strip(
            &entry
                .get("archive")
                .filter(|value| truthy(value))
                .map(python_str_value)
                .unwrap_or_default(),
        )
        .to_string();
        if entry_mode == "replace" {
            retiring = true;
            if decision.is_empty() {
                report.warn(
                    ".crafty.json",
                    format!(
                        "framework {} is replaced without a decision record: name the ADR (`decision: ADR-NNNN`)",
                        crate::pyjson::py_str_repr(&name)
                    ),
                );
            }
            if archive.is_empty() {
                report.warn(
                    ".crafty.json",
                    format!(
                        "framework {} names no `archive`: retire its history under docs/reference/archive/ (references/73-replacement.md)",
                        crate::pyjson::py_str_repr(&name)
                    ),
                );
            } else if !root.join(&archive).is_dir() {
                report.warn(
                    ".crafty.json",
                    format!(
                        "framework {} archive {} does not exist",
                        crate::pyjson::py_str_repr(&name),
                        crate::pyjson::py_str_repr(&archive)
                    ),
                );
            }
        }
        if entry.get("retired").is_some_and(truthy) {
            {
                let paths = iter_values(entry.get("paths"));
                for path in &paths {
                    let path = py_strip(&python_str_value(path)).to_string();
                    if !path.is_empty() && root.join(&path).exists() {
                        report.warn(
                            ".crafty.json",
                            format!(
                                "framework {} is retired but {} still exists: archive it or delete it with the decision record",
                                crate::pyjson::py_str_repr(&name),
                                crate::pyjson::py_str_repr(&path)
                            ),
                        );
                    }
                }
            }
        }
    }
    if let Some(Value::Object(global)) = config_object.get("global") {
        let path = py_strip(
            &global
                .get("path")
                .filter(|value| truthy(value))
                .map(python_str_value)
                .unwrap_or_default(),
        )
        .to_string();
        if !path.is_empty() && !root.join(&path).is_file() {
            report.warn(
                ".crafty.json",
                format!(
                    "global layer {} does not exist",
                    crate::pyjson::py_str_repr(&path)
                ),
            );
        }
        let digest = py_strip(
            &global
                .get("digest")
                .filter(|value| truthy(value))
                .map(python_str_value)
                .unwrap_or_default(),
        )
        .to_string();
        if !digest.is_empty() && !is_hex_digest(&digest) {
            report.warn(
                ".crafty.json",
                "global.digest must be a 12-64 character hex digest",
            );
        }
    }
    if retiring {
        report.info_set(
            "mode",
            Json::string(if mode.is_empty() { "replace" } else { &mode }),
        );
    }
}

/// Python `re.fullmatch(r"[0-9a-f]{12,64}", digest)`.
fn is_hex_digest(value: &str) -> bool {
    (12..=64).contains(&value.len())
        && value
            .chars()
            .all(|character| character.is_ascii_digit() || ('a'..='f').contains(&character))
}

// --------------------------------------------------------------------------- 34. rule selection

/// Python `recorded_rules(cfg)`.
fn recorded_rules(cfg: Option<&Value>) -> BTreeMap<String, (String, String)> {
    fn add(
        out: &mut BTreeMap<String, (String, String)>,
        ids: Option<&Value>,
        state: &str,
        family: &str,
    ) {
        let items = iter_values(ids);
        for item in &items {
            let item = match item {
                Value::Object(object) => object.get("id"),
                other => Some(other),
            };
            if let Some(Value::String(text)) = item {
                let text = py_strip(text);
                if !text.is_empty() {
                    out.insert(text.to_string(), (state.to_string(), family.to_string()));
                }
            }
        }
    }
    let mut out = BTreeMap::new();
    let Some(config_object) = cfg.and_then(|value| value.as_object()) else {
        return out;
    };
    {
        let languages = iter_values(config_object.get("languages"));
        for entry in &languages {
            let Some(entry) = entry.as_object() else {
                continue;
            };
            let family = entry
                .get("name")
                .map(python_str_value)
                .unwrap_or_else(|| "language".to_string());
            add(&mut out, entry.get("rules_adopted"), "adopted", &family);
            add(&mut out, entry.get("rules_skipped"), "skipped", &family);
        }
    }
    {
        let domains = iter_values(config_object.get("domains"));
        for entry in &domains {
            let Some(entry) = entry.as_object() else {
                continue;
            };
            let family = entry
                .get("name")
                .map(python_str_value)
                .unwrap_or_else(|| "domain".to_string());
            add(&mut out, entry.get("rules_adopted"), "adopted", &family);
            add(&mut out, entry.get("rules_skipped"), "skipped", &family);
            add(
                &mut out,
                entry.get("cross_domain_adopted"),
                "adopted",
                "cross-domain",
            );
            add(
                &mut out,
                entry.get("cross_domain_skipped"),
                "skipped",
                "cross-domain",
            );
        }
    }
    out
}

/// Python `check_rule_selection`.
pub(crate) fn check_rule_selection(
    report: &mut Report,
    root: &Path,
    cfg: Option<&Value>,
    skill_dir: Option<&Path>,
) {
    let recorded = recorded_rules(cfg);
    let principles = read_text(&root.join("docs/spec/principles.md")).unwrap_or_default();
    let agents = read_text(&root.join(AGENTS_FILE)).unwrap_or_default();
    let in_principles = rule_ids(&principles);
    let in_agents = rule_ids(&agents);
    if recorded.is_empty() {
        if !in_principles.is_empty() || !in_agents.is_empty() {
            report.warn(
                ".crafty.json",
                "rule IDs appear in principles/AGENTS but no languages[]/domains[] selection is recorded: re-run /crafty or record the selection",
            );
        }
        return;
    }
    if principles.is_empty() {
        report.error(
            "docs/spec/principles.md",
            "missing while rules are recorded in .crafty.json",
        );
    }
    let mut duplicates: BTreeSet<String> = BTreeSet::new();
    for id in &in_principles {
        if in_principles.iter().filter(|other| *other == id).count() > 1 {
            duplicates.insert(id.clone());
        }
    }
    for id in duplicates {
        report.error(
            "docs/spec/principles.md",
            format!("rule {id} is listed more than once"),
        );
    }
    for (id, (state, family)) in &recorded {
        let present = in_principles.contains(id) || in_agents.contains(id);
        if state == "adopted" && !present {
            report.error(
                ".crafty.json",
                format!(
                    "`{id}` ({family}) is recorded as adopted but appears in neither docs/spec/principles.md nor AGENTS.md"
                ),
            );
        }
        if state == "skipped" && present {
            report.error(
                "docs/spec/principles.md",
                format!("`{id}` is recorded as skipped but was written as a rule"),
            );
        }
    }
    if let Some(skill_dir) = skill_dir {
        if let Some(menu) = config::known_menu_ids(skill_dir) {
            for (id, (_, family)) in &recorded {
                if !menu.contains(id) {
                    report.warn(
                        ".crafty.json",
                        format!(
                            "`{id}` ({family}) is not in the current rule menus: the menu renamed or removed it — the project keeps the rule as project content; never delete it silently"
                        ),
                    );
                }
            }
            let mut written: BTreeSet<String> = in_principles.iter().cloned().collect();
            written.extend(in_agents.iter().cloned());
            for id in written {
                if !recorded.contains_key(&id) && !menu.contains(&id) {
                    report.warn(
                        "docs/spec/principles.md",
                        format!(
                            "`{id}` is not a current menu ID: check the menu or record it in .crafty.json"
                        ),
                    );
                }
            }
        }
    }
}

// --------------------------------------------------------------------------- 35/36. duplicates + traceability

/// Python `check_duplicate_rules`.
pub(crate) fn check_duplicate_rules(
    report: &mut Report,
    root: &Path,
    cfg: Option<&Value>,
    agents_text: &str,
) {
    let spec_tree = docs_paths(cfg).spec_tree;
    if spec_tree.is_empty() {
        return;
    }
    let Some(principles) = read_text(&root.join(&spec_tree).join("principles.md")) else {
        return;
    };
    let mut spec_rules: BTreeMap<String, String> = BTreeMap::new();
    for line in super::text::python_splitlines(&principles) {
        if !line.contains("Enforced by") && !text_has_rule_id(line) {
            continue;
        }
        let normalized = normalize_rule_text(line);
        if normalized.chars().count() >= 20 {
            spec_rules.insert(normalized, py_strip(line).to_string());
        }
    }
    if spec_rules.is_empty() {
        return;
    }
    for (index, rule) in hard_rules(agents_text).iter().enumerate() {
        let normalized = normalize_rule_text(rule);
        if normalized.chars().count() >= 20 && spec_rules.contains_key(&normalized) {
            report.warn(
                AGENTS_FILE,
                format!(
                    "hard rule {} duplicates a line in {spec_tree}/principles.md: keep the rule in the spec (one authority) and link it from `AGENTS.md` instead (references/30-docs-spec.md §7)",
                    index + 1
                ),
            );
        }
    }
}

/// Python `RULE_ID_TEXT.search(line)`: `\b[A-Z]{1,4}-\d{2}\b`.
fn text_has_rule_id(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index].is_ascii_uppercase() && crate::check::text::boundary_before(text, index) {
            let mut letters = index;
            while letters < bytes.len()
                && bytes[letters].is_ascii_uppercase()
                && letters - index < 4
            {
                letters += 1;
            }
            if letters > index
                && bytes.get(letters) == Some(&b'-')
                && bytes.get(letters + 1).is_some_and(u8::is_ascii_digit)
                && bytes.get(letters + 2).is_some_and(u8::is_ascii_digit)
                && crate::check::text::boundary_after(text, letters + 3)
            {
                return true;
            }
        }
        index += 1;
    }
    false
}

/// Python `check_traceability`.
pub(crate) fn check_traceability(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let spec_tree = docs_paths(cfg).spec_tree;
    if spec_tree.is_empty() {
        return;
    }
    let product = root.join(&spec_tree).join("product.md");
    if !product.is_file() {
        return;
    }
    let text = read_text(&product).unwrap_or_default();
    let mut ids: BTreeSet<String> = requirement_ids(&text).into_iter().collect();
    if ids.is_empty() {
        return;
    }
    let mode = get_object(cfg, "traceability")
        .and_then(|traceability| traceability.get("enforce"))
        .map(|value| py_strip(&python_str_value(value)).to_lowercase())
        .unwrap_or_else(|| "warn".to_string());
    let hard = mode == "error";
    let mut roots: Vec<String> = [
        "tests",
        "test",
        "e2e",
        "spec",
        "src",
        "docs/reference",
        "ROADMAP.md",
    ]
    .iter()
    .filter(|name| root.join(name).exists())
    .map(|name| (*name).to_string())
    .collect();
    if let Some(records) = get_object(cfg, "records") {
        for key in ["changes", "receipts"] {
            let extra = py_strip(&str_or_empty(records.get(key))).to_string();
            let extra = strip_chars(&extra, "/").to_string();
            if !extra.is_empty() && !roots.contains(&extra) && root.join(&extra).exists() {
                roots.push(extra);
            }
        }
    }
    let mut covered: BTreeSet<String> = BTreeSet::new();
    for base in roots {
        let full = root.join(&base);
        let mut candidates: Vec<PathBuf> = Vec::new();
        if full.is_file() {
            candidates.push(full.clone());
        }
        walk_unsorted(&full, &mut candidates);
        for path in candidates {
            let relative = rel(root, &path);
            if relative.starts_with(&format!("{}/", spec_tree.trim_end_matches('/'))) {
                continue;
            }
            if in_archive(&relative, cfg) {
                continue;
            }
            if !TRACE_TEXT_EXT
                .iter()
                .chain(TRACE_EXTRA_EXT.iter())
                .any(|extension| {
                    path.extension()
                        .is_some_and(|actual| actual == extension.trim_start_matches('.'))
                })
            {
                continue;
            }
            match std::fs::metadata(&path) {
                Ok(metadata) if metadata.len() > 512 * 1024 => continue,
                Ok(_) => {}
                Err(_) => continue,
            }
            let content = read_text(&path).unwrap_or_default();
            for id in &ids {
                if content.contains(id.as_str()) {
                    covered.insert(id.clone());
                }
            }
        }
    }
    let ordered: Vec<String> = ids.iter().cloned().collect();
    for id in &ordered {
        if !covered.contains(id) {
            let message = format!(
                "{id} has no trace outside the spec tree: add a test/e2e/acceptance reference containing the ID, or remove the requirement"
            );
            if hard {
                report.error("docs/spec/product.md", message);
            } else {
                report.warn("docs/spec/product.md", message);
            }
        }
    }
    report.info_set(
        "requirements",
        Json::string(format!("{}/{} traced", covered.len(), ids.len())),
    );
    ids.clear();
}

/// Python `os.walk(full)` collecting every file (dirs filtered by `SKIP_DIRS`).
fn walk_unsorted(full: &Path, candidates: &mut Vec<PathBuf>) {
    fn recurse(current: &Path, candidates: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(current) else {
            return;
        };
        let mut directories = Vec::new();
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if file_type.is_dir() {
                if !config::SKIP_DIRS.contains(&name.as_str()) {
                    directories.push(entry.path());
                }
            } else {
                candidates.push(entry.path());
            }
        }
        for directory in directories {
            recurse(&directory, candidates);
        }
    }
    if full.is_dir() {
        recurse(full, candidates);
    }
}

// --------------------------------------------------------------------------- repo_check

/// Python `repo_check(root, cfg=None, skill_dir=None)`; the `cfg` argument is the already loaded
/// `.crafty.json` (or Python's invalid-JSON marker) so the caller controls loading once.
pub(crate) fn repo_check_with_load(
    root: &Path,
    load: config::ConfigLoad,
    skill_dir: Option<&Path>,
) -> Report {
    let mut report = Report::new();
    let mut invalid = false;
    let mut cfg: Option<Value> = match load {
        config::ConfigLoad::Missing => None,
        config::ConfigLoad::Invalid(message) => {
            report.error(".crafty.json", format!("invalid JSON: {message}"));
            invalid = true;
            None
        }
        config::ConfigLoad::Value(value) => Some(value),
    };
    if !invalid && cfg.is_none() && root.join(AGENTS_FILE).is_file() {
        report.warn(
            ".crafty.json",
            ".crafty.json is missing: re-run /crafty to record domain and commands",
        );
    }
    let agents_text = check_agents_size(&mut report, root, cfg.as_ref());
    let skills = check_router(&mut report, root, &agents_text);
    check_skills(&mut report, root, cfg.as_ref(), &skills);
    check_template_skills(&mut report, root, cfg.as_ref(), &agents_text, &skills);
    check_load_sets(&mut report, root, cfg.as_ref(), &skills);
    check_hard_rules(&mut report, root, cfg.as_ref(), &agents_text);
    check_check_wiring(&mut report, root, cfg.as_ref(), &agents_text);
    check_worktree_wiring(&mut report, root, cfg.as_ref());
    check_catalog(&mut report, root, cfg.as_ref(), &skills);
    check_nested_agents(&mut report, root, &agents_text, cfg.as_ref());
    check_checks_config(&mut report, root, cfg.as_ref(), &agents_text);
    check_hierarchy(&mut report, root, cfg.as_ref());
    check_quality(&mut report, root, cfg.as_ref());
    check_coverage(&mut report, root, cfg.as_ref());
    check_records(&mut report, root, cfg.as_ref());
    check_ledgers(&mut report, root, cfg.as_ref());
    check_evidence_command(&mut report, root, cfg.as_ref());
    check_citations(&mut report, root, cfg.as_ref());
    check_commands(&mut report, root, cfg.as_ref());
    check_index(&mut report, root, cfg.as_ref());
    check_authority(&mut report, root, cfg.as_ref());
    check_decisions(&mut report, root, cfg.as_ref());
    check_enforcers(&mut report, root, cfg.as_ref());
    check_secrets(&mut report, root);
    check_assets(&mut report, root, cfg.as_ref());
    check_reference(&mut report, root, cfg.as_ref());
    check_reference_constraints(&mut report, root, cfg.as_ref());
    check_claude_link(&mut report, root);
    check_delivery_baseline(&mut report, root, cfg.as_ref());
    check_owner_actions(&mut report, root);
    check_missing_fact_lanes(&mut report, root, cfg.as_ref());
    check_ci(&mut report, root, cfg.as_ref());
    check_workflow(&mut report, root, cfg.as_ref());
    check_state_repo(&mut report, root, cfg.as_ref());
    check_frameworks(&mut report, root, cfg.as_ref());
    check_rule_selection(&mut report, root, cfg.as_ref(), skill_dir);
    check_duplicate_rules(&mut report, root, cfg.as_ref(), &agents_text);
    check_traceability(&mut report, root, cfg.as_ref());
    report.info_set(
        "skills",
        Json::strings(&skills.iter().cloned().collect::<Vec<String>>()),
    );
    let domain = cfg
        .as_ref()
        .and_then(|value| value.as_object())
        .and_then(|object| object.get("domain"))
        .map(Json::from_serde)
        .unwrap_or_else(|| Json::string("?"));
    report.info_set("domain", domain);
    let _ = cfg.take();
    report
}

/// Python `repo_check(root)` (loads `.crafty.json` itself).
pub(crate) fn repo_check(root: &Path, skill_dir: Option<&Path>) -> Report {
    repo_check_with_load(root, config::load_config(root), skill_dir)
}

/// `workflow.enabled=true`: the project's label manifest must parse and validate, the GitHub human
/// view (`.github/labels.md` `gh label create` lines) must mirror the manifest exactly, and no
/// retired label may be provisioned. Gitea has no label file after 3.0 (the crate manifest is
/// authoritative); a leftover 1.x `.gitea/labels.sh` is reported so the refresh can remove it.
fn check_label_manifest(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let host = workflow_host(cfg);
    let manifest_path = root.join(labels::MANIFEST_PATH);
    let manifest_text = match read_text(&manifest_path) {
        Some(text) => text,
        None => {
            report.error(
                rel(root, &manifest_path),
                "workflow.enabled=true but the label manifest is missing: copy tools/crafty/ whole (refresh /crafty)",
            );
            return;
        }
    };
    let manifest = match labels::parse_manifest(&manifest_text) {
        Ok(manifest) => manifest,
        Err(message) => {
            report.error(
                rel(root, &manifest_path),
                format!("the label manifest is invalid: {message}"),
            );
            return;
        }
    };
    let problems = labels::validate_manifest(&manifest);
    for problem in &problems {
        report.error(
            rel(root, &manifest_path),
            format!("the label manifest is invalid: {problem}"),
        );
    }
    if problems.is_empty() && manifest != *labels::manifest() {
        report.warn(
            rel(root, &manifest_path),
            "the label manifest differs from the shipped toolkit: the next /crafty refresh re-renders the crate copy",
        );
    }
    if host == "github" {
        let labels_path = root.join(".github").join("labels.md");
        let labels_text = match read_text(&labels_path) {
            Some(text) => text,
            None => {
                report.error(
                    rel(root, &labels_path),
                    "workflow.enabled=true but .github/labels.md is missing: the GitHub label set is never provisioned",
                );
                return;
            }
        };
        let mut provisioned: Vec<(String, String, String)> = Vec::new();
        for line in labels::github_label_lines(&labels_text) {
            match parse_label_command(&line) {
                Ok(entry) => provisioned.push(entry),
                Err(message) => report.error(rel(root, &labels_path), message),
            }
        }
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for (name, color, description) in &provisioned {
            if !seen.insert(name.clone()) {
                report.error(
                    rel(root, &labels_path),
                    format!(
                        "label {} is provisioned more than once",
                        crate::pyjson::py_str_repr(name)
                    ),
                );
                continue;
            }
            match manifest.label(name) {
                None => report.error(
                    rel(root, &labels_path),
                    format!(
                        "provisioned label {} is not in the label manifest; retired labels must not be provisioned",
                        crate::pyjson::py_str_repr(name)
                    ),
                ),
                Some(label) if !label.on(Host::Github) => report.error(
                    rel(root, &labels_path),
                    format!(
                        "label {} is provisioned on GitHub but the manifest limits it to another host",
                        crate::pyjson::py_str_repr(name)
                    ),
                ),
                Some(label) => {
                    let provisioned_color = color.trim_start_matches('#').to_lowercase();
                    if provisioned_color != label.color {
                        report.error(
                            rel(root, &labels_path),
                            format!(
                                "label {} color is {} in .github/labels.md but {} in the manifest",
                                crate::pyjson::py_str_repr(name),
                                crate::pyjson::py_str_repr(color),
                                crate::pyjson::py_str_repr(&label.color)
                            ),
                        );
                    }
                    if description != &label.description {
                        report.error(
                            rel(root, &labels_path),
                            format!(
                                "label {} description differs from the manifest",
                                crate::pyjson::py_str_repr(name)
                            ),
                        );
                    }
                }
            }
        }
        for label in manifest.active(Host::Github) {
            if !seen.contains(&label.name) {
                report.error(
                    rel(root, &labels_path),
                    format!(
                        "label manifest has {} but .github/labels.md does not provision it",
                        crate::pyjson::py_str_repr(&label.name)
                    ),
                );
            }
        }
    } else {
        let legacy = root.join(".gitea").join("labels.sh");
        if legacy.is_file() {
            report.warn(
                rel(root, &legacy),
                "the legacy .gitea/labels.sh is still present; Gitea labels come from the crate manifest and the next /crafty refresh removes the file",
            );
        }
    }
}

/// Parse one `gh label create "NAME" --color COLOR --description "DESC" --force` line strictly, so a
/// shell expansion or an unknown flag is a finding instead of being executed.
fn parse_label_command(line: &str) -> Result<(String, String, String), String> {
    let words = shell_words(line).map_err(|error| {
        format!(
            "cannot parse label command {}: {error}",
            crate::pyjson::py_str_repr(line)
        )
    })?;
    if words.len() < 7 || words[0] != "gh" || words[1] != "label" || words[2] != "create" {
        return Err(format!(
            "unrecognised label command {}: expected `gh label create \"NAME\" --color HEX --description TEXT`",
            crate::pyjson::py_str_repr(line)
        ));
    }
    let name = words[3].clone();
    let mut color = None;
    let mut description = None;
    let mut index = 4;
    while index < words.len() {
        match words[index].as_str() {
            "--color" if index + 1 < words.len() => {
                color = Some(words[index + 1].clone());
                index += 2;
            }
            "--description" if index + 1 < words.len() => {
                description = Some(words[index + 1].clone());
                index += 2;
            }
            "--force" => index += 1,
            other => {
                return Err(format!(
                    "unrecognised token {} in label command {}",
                    crate::pyjson::py_str_repr(other),
                    crate::pyjson::py_str_repr(line)
                ));
            }
        }
    }
    match (color, description) {
        (Some(color), Some(description)) => Ok((name, color, description)),
        _ => Err(format!(
            "label command {} is missing --color or --description",
            crate::pyjson::py_str_repr(line)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separator_cells_match_python() {
        assert!(separator_row_cell("--"));
        assert!(separator_row_cell(":--:"));
        assert!(!separator_row_cell("-"));
        assert!(!separator_row_cell(":-:"));
        assert!(!separator_row_cell("x"));
    }

    #[test]
    fn hex_digest_matches_python() {
        assert!(is_hex_digest("0123456789ab"));
        assert!(!is_hex_digest("0123456789a"));
        assert!(!is_hex_digest("0123456789zz"));
        assert!(is_hex_digest(&"a".repeat(64)));
        assert!(!is_hex_digest(&"a".repeat(65)));
    }

    #[test]
    fn rule_ids_in_text_match_python() {
        assert!(text_has_rule_id("see TS-01"));
        assert!(!text_has_rule_id("see TS-1"));
        assert!(text_has_rule_id("see ATS-01"));
        assert!(text_has_rule_id("see R-01-001"));
    }

    #[test]
    fn heading_contains_any_keeps_original_offsets_for_unicode_text() {
        // U+0130 lowercases to two code points, so offsets from a lowercased copy panic when they
        // index the original; the heading must still be recognised.
        assert!(heading_contains_any(
            "## İİİİİİİ impact",
            &[("影响面", false), ("impact", true)],
        ));
        assert!(heading_contains_any(
            "## İİİİİİİ IMPACT",
            &[("影响面", false), ("impact", true)],
        ));
        assert!(heading_contains_any(
            "## İİİİİİİ 影响面",
            &[("影响面", false), ("impact", true)],
        ));
        assert!(!heading_contains_any(
            "# İİİİİİİ no section",
            &[("影响面", false), ("impact", true)],
        ));
    }

    #[test]
    fn quarantine_entries_need_an_issue_reference() {
        let root = std::env::temp_dir().join(format!(
            "crafty-quarantine-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(root.join("tests")).expect("create tests dir");
        let cfg = serde_json::json!({
            "ledgers": {"quarantined": "tests/QUARANTINED_TESTS"},
        });
        let run = |line: &str| {
            std::fs::write(root.join("tests/QUARANTINED_TESTS"), format!("{line}\n"))
                .expect("write ledger");
            let mut report = Report::new();
            check_ledgers(&mut report, &root, Some(&cfg));
            report
        };
        let missing = run("demo_flaky 2026-12-01");
        assert!(
            missing.errors.iter().any(|problem| problem
                .message
                .contains("needs `<id> <issue> <YYYY-MM-DD>`")),
            "{:?}",
            missing.errors
        );
        for line in [
            "demo_flaky #12 2026-12-01",
            "demo_flaky https://example.invalid/acme/demo/issues/12 2026-12-01",
            "demo_flaky repo/issues/12 2026-12-01",
        ] {
            let report = run(line);
            assert!(
                report
                    .errors
                    .iter()
                    .all(|problem| !problem.message.contains("needs `<id> <issue>")),
                "{line}: {:?}",
                report.errors
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reference_tree_follows_the_configuration() {
        let root = std::env::temp_dir().join(format!(
            "crafty-reference-tree-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(root.join("docs/ref/why")).expect("create configured tree");
        std::fs::create_dir_all(root.join("docs/reference/why")).expect("create default tree");
        std::fs::write(root.join("docs/ref/why/bad.md"), "# Bad\n").expect("write configured file");
        std::fs::write(root.join("docs/reference/why/left.md"), "# Left\n")
            .expect("write default file");
        let cfg = serde_json::json!({"docs": {"reference_tree": "docs/ref"}});
        let mut report = Report::new();
        check_reference(&mut report, &root, Some(&cfg));
        assert!(
            report
                .warnings
                .iter()
                .any(|problem| problem.path == "docs/ref/why/bad.md"
                    && problem.message.contains("no front matter")),
            "{:?}",
            report.warnings
        );
        assert!(
            report
                .warnings
                .iter()
                .all(|problem| !problem.path.starts_with("docs/reference/")),
            "the default tree must not take part: {:?}",
            report.warnings
        );
        let disabled = serde_json::json!({"docs": {"reference_tree": ""}});
        let mut skipped = Report::new();
        check_reference(&mut skipped, &root, Some(&disabled));
        assert!(skipped.warnings.is_empty());
        assert!(skipped.info.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    fn delivery_baseline_temp_root() -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "crafty-delivery-baseline-{}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).expect("create delivery baseline root");
        root
    }

    fn write_delivery_baseline(root: &Path, entries: &[&str]) {
        for relative in entries {
            match relative.strip_suffix("/**") {
                Some(directory) => {
                    let directory = root.join(directory);
                    std::fs::create_dir_all(&directory).expect("create baseline directory");
                    std::fs::write(directory.join("lib.rs"), "// fixture\n")
                        .expect("write baseline directory file");
                }
                None => {
                    let path = root.join(relative);
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent).expect("create baseline parent");
                    }
                    std::fs::write(path, "fixture\n").expect("write baseline file");
                }
            }
        }
    }

    fn delivery_info_strings(report: &Report, key: &str) -> Vec<String> {
        report
            .info
            .iter()
            .find(|(name, _)| name == key)
            .and_then(|(_, value)| match value {
                Json::Array(items) => Some(
                    items
                        .iter()
                        .filter_map(|item| match item {
                            Json::String(text) => Some(text.clone()),
                            _ => None,
                        })
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn delivery_info_int(report: &Report, key: &str) -> Option<i64> {
        report
            .info
            .iter()
            .find(|(name, _)| name == key)
            .and_then(|(_, value)| match value {
                Json::Int(number) => Some(*number),
                _ => None,
            })
    }

    #[test]
    fn delivery_baseline_errors_when_a_generation_record_exists() {
        let root = delivery_baseline_temp_root();
        // Any top-level `generation` value (object, string, even the empty string) records that
        // crafty wrote this tree, so completeness is enforced: a missing CI file is an error.
        for generation in [
            serde_json::json!({"skill_version": "3.4.2"}),
            serde_json::json!("3.4.2"),
            serde_json::json!(""),
        ] {
            let cfg = serde_json::json!({
                "hosting": {"kind": "github"},
                "generation": generation,
            });
            let mut report = Report::new();
            check_delivery_baseline(&mut report, &root, Some(&cfg));
            assert!(
                report
                    .errors
                    .iter()
                    .any(|problem| problem.path == ".github/workflows/ci.yml"
                        && problem
                            .message
                            .contains("delivery baseline file is missing or empty")),
                "{generation}: {:?}",
                report.errors
            );
            assert_eq!(delivery_info_int(&report, "delivery_baseline"), Some(25));
            assert_eq!(
                delivery_info_strings(&report, "delivery_baseline_files").len(),
                25
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delivery_baseline_without_generation_warns_once_and_skips() {
        let root = delivery_baseline_temp_root();
        let cfg = serde_json::json!({"hosting": {"kind": "gitea"}});
        let mut report = Report::new();
        check_delivery_baseline(&mut report, &root, Some(&cfg));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
        assert_eq!(report.warnings[0].path, ".crafty.json");
        assert_eq!(
            report.warnings[0].message,
            "delivery baseline completeness is not enforced: .crafty.json has no generation record, workflow.enabled and framework_skills; re-run /crafty refresh to record the generation before this check can enforce the baseline (references/50-enforcement.md item 37)"
        );
        // The skip is visible (one warning, no info) but not an error, and no other delivery
        // baseline problem is produced.
        assert!(report.info.is_empty(), "{:?}", report.info);
        assert!(
            report
                .errors
                .iter()
                .all(|problem| !problem.message.contains("delivery baseline")),
            "{:?}",
            report.errors
        );
        // The older generated-project signals keep the hard path exactly as before.
        for cfg in [
            serde_json::json!({"hosting": {"kind": "github"}, "workflow": {"enabled": true}}),
            serde_json::json!({"hosting": {"kind": "github"}, "framework_skills": ["demo"]}),
        ] {
            let mut forced = Report::new();
            check_delivery_baseline(&mut forced, &root, Some(&cfg));
            assert!(
                forced
                    .warnings
                    .iter()
                    .all(|problem| !problem.message.contains("is not enforced")),
                "{:?}",
                forced.warnings
            );
            assert!(
                forced
                    .errors
                    .iter()
                    .any(|problem| problem.path == ".github/workflows/ci.yml"),
                "{:?}",
                forced.errors
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delivery_baseline_files_info_lists_the_sorted_expected_set() {
        let root = delivery_baseline_temp_root();
        let github: Vec<&str> = COMMON_DELIVERY_BASELINE
            .iter()
            .chain(DELIVERY_BASELINE_GITHUB.iter())
            .copied()
            .collect();
        let gitea: Vec<&str> = COMMON_DELIVERY_BASELINE
            .iter()
            .chain(DELIVERY_BASELINE_GITEA.iter())
            .copied()
            .collect();
        write_delivery_baseline(&root, &github);
        write_delivery_baseline(&root, &gitea);
        for (host, expected_len, key) in [
            ("gitea", 24usize, ".gitea/workflows/ci.yml"),
            ("github", 25usize, ".github/workflows/ci.yml"),
        ] {
            let cfg = serde_json::json!({
                "hosting": {"kind": host},
                "generation": {"skill_version": "3.4.2"},
                "workflow": {"enabled": true},
            });
            let mut report = Report::new();
            check_delivery_baseline(&mut report, &root, Some(&cfg));
            assert!(report.errors.is_empty(), "{host}: {:?}", report.errors);
            assert_eq!(
                delivery_info_int(&report, "delivery_baseline"),
                Some(expected_len as i64),
                "{host}"
            );
            let files = delivery_info_strings(&report, "delivery_baseline_files");
            assert_eq!(files.len(), expected_len, "{host}: {files:?}");
            let mut sorted = files.clone();
            sorted.sort();
            assert_eq!(files, sorted, "{host}");
            for expected in [key, "AGENTS.md", "tools/crafty/src/**"] {
                assert!(
                    files.contains(&expected.to_string()),
                    "{host} missing {expected}: {files:?}"
                );
            }
            // `crafty check --json` carries the additive machine-readable expected set itself.
            let rendered = crate::check::emit(&report, true, false);
            assert!(
                rendered.contains("\"delivery_baseline_files\": ["),
                "{host}: {rendered}"
            );
            assert!(
                rendered.contains(&format!("\"delivery_baseline\": {expected_len}")),
                "{host}: {rendered}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
