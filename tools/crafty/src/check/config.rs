//! Configuration, path and command helpers for `crafty check`.
//!
//! These are the Rust transcriptions of `crafty_check.py`'s configuration readers:
//! `load_config`, `docs_paths`, `runtime_paths`, `configured_commands`, `command_resolves`,
//! `manifest_scripts`/`make_targets`/`just_recipes`, `lane_texts`/`lane_runs`, `tracked_files`,
//! `framework_docs`, `ecosystem_tools`, `known_menu_ids` and the two git/date helpers.

use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::pyjson::python_json_error;

use super::text::{is_absolute, py_strip, read_text, repo_path, strip_chars};

pub(crate) const AGENTS_FILE: &str = "AGENTS.md";
pub(crate) const SKILLS_DIR: &str = ".agents/skills";
pub(crate) const CLAUDE_LINK: &str = ".claude/skills";

/// Directories whose contents are never treated as framework citations.
pub(crate) const SKIP_DIRS: [&str; 21] = [
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    "coverage",
    "vendor",
    ".venv",
    "venv",
    "env",
    "__pycache__",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".cache",
    ".tox",
    ".gradle",
    ".idea",
    ".vs",
    "plan",
];

pub(crate) const HOST_WORKFLOW_DIRS: [&str; 2] = [".github/workflows", ".gitea/workflows"];
pub(crate) const UNMODELLED_CI: [&str; 4] = [
    ".drone.yml",
    ".drone.jsonnet",
    ".gitlab-ci.yml",
    "Jenkinsfile",
];

/// Python `load_config(root)`'s three outcomes.
#[derive(Debug, Clone)]
pub(crate) enum ConfigLoad {
    /// `.crafty.json` is absent (or unreadable).
    Missing,
    /// Parsed JSON object.
    Value(Value),
    /// `.crafty.json` exists but is not valid JSON; the message is Python's decoder message.
    Invalid(String),
}

/// Python `load_config(root)`: read `.crafty.json`, tolerate absence and report bad JSON.
pub(crate) fn load_config(root: &Path) -> ConfigLoad {
    let Some(text) = read_text(&root.join(".crafty.json")) else {
        return ConfigLoad::Missing;
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(object)) => ConfigLoad::Value(Value::Object(object)),
        Ok(_) => ConfigLoad::Missing,
        Err(error) => ConfigLoad::Invalid(python_json_error(&error, &text)),
    }
}

// --------------------------------------------------------------------------- value access helpers

/// Python `(cfg or {}).get(key)`.
pub(crate) fn get<'a>(cfg: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    match cfg {
        Some(Value::Object(object)) => object.get(key),
        _ => None,
    }
}

/// Python `(cfg or {}).get(key) or {}` when a dict is expected.
pub(crate) fn get_object<'a>(
    cfg: Option<&'a Value>,
    key: &str,
) -> Option<&'a serde_json::Map<String, Value>> {
    match get(cfg, key) {
        Some(Value::Object(object)) => Some(object),
        _ => None,
    }
}

/// Python iteration over `value or []`: arrays yield items, strings yield characters and objects
/// yield their keys (Python only raises for numbers/booleans, which are normalised away here — one
/// of the documented traceback-path divergences). The checker iterates configuration lists this
/// way before it validates them, so malformed shapes must produce the same per-item errors.
pub(crate) fn iter_values(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::String(text)) => text
            .chars()
            .map(|character| Value::String(character.to_string()))
            .collect(),
        Some(Value::Object(object)) => object
            .keys()
            .map(|key| Value::String(key.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

/// Python `caps_of(cfg)`.
pub(crate) fn caps(cfg: Option<&Value>) -> Option<&serde_json::Map<String, Value>> {
    match get(cfg, "caps") {
        Some(Value::Object(object)) => Some(object),
        _ => None,
    }
}

/// Python `configured_commands(cfg)`.
pub(crate) fn configured_commands(cfg: Option<&Value>) -> Vec<String> {
    let Some(checks) = get_object(cfg, "checks") else {
        return Vec::new();
    };
    let mut commands = Vec::new();
    for (key, value) in checks {
        if key == "evidence" || key == "require_wired" || key.starts_with('_') {
            continue;
        }
        if let Value::String(text) = value {
            if !py_strip(text).is_empty() {
                commands.push(text.clone());
            }
        }
    }
    commands
}

/// Python `(cfg or {}).get("checks") or {}` (a dict view).
pub(crate) fn checks_object(cfg: Option<&Value>) -> Option<&serde_json::Map<String, Value>> {
    get_object(cfg, "checks")
}

// --------------------------------------------------------------------------- docs paths

/// Python `DOCS_DEFAULTS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocsPaths {
    pub spec_tree: String,
    pub reference_tree: String,
    pub decisions: String,
    pub spec_index: String,
    pub reference_index: String,
    pub quality: String,
    pub coverage: String,
}

impl Default for DocsPaths {
    fn default() -> Self {
        DocsPaths {
            spec_tree: "docs/spec".to_string(),
            reference_tree: "docs/reference".to_string(),
            decisions: "docs/spec/decisions".to_string(),
            spec_index: "docs/spec/README.md".to_string(),
            reference_index: "docs/reference/README.md".to_string(),
            quality: "docs/spec/quality.md".to_string(),
            coverage: "docs/spec/coverage.md".to_string(),
        }
    }
}

/// Python `docs_paths(cfg)`: configured doc paths; an empty tree value disables that tree.
pub(crate) fn docs_paths(cfg: Option<&Value>) -> DocsPaths {
    let mut paths = DocsPaths::default();
    let docs = match get(cfg, "docs") {
        Some(Value::Object(object)) => Some(object),
        _ => None,
    };
    let Some(docs) = docs else {
        return paths;
    };
    let keys = [
        "spec_tree",
        "reference_tree",
        "decisions",
        "spec_index",
        "reference_index",
        "quality",
        "coverage",
    ];
    for key in keys {
        let Some(value) = docs.get(key) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let text = py_strip(&super::text::py_str_value(value)).to_string();
        if !text.is_empty() {
            set_path(&mut paths, key, text);
        } else if matches!(key, "spec_tree" | "reference_tree" | "decisions") {
            set_path(&mut paths, key, String::new());
        }
    }
    if docs.contains_key("spec_tree") {
        for (key, name) in [
            ("spec_index", "README.md"),
            ("quality", "quality.md"),
            ("coverage", "coverage.md"),
            ("decisions", "decisions"),
        ] {
            if docs.contains_key(key) {
                continue;
            }
            let spec_tree = paths.spec_tree.clone();
            set_path(
                &mut paths,
                key,
                if spec_tree.is_empty() {
                    String::new()
                } else {
                    format!("{spec_tree}/{name}")
                },
            );
        }
    }
    if docs.contains_key("reference_tree") {
        let reference_tree = paths.reference_tree.clone();
        paths.reference_index = if reference_tree.is_empty() {
            String::new()
        } else {
            format!("{reference_tree}/README.md")
        };
    }
    paths
}

fn set_path(paths: &mut DocsPaths, key: &str, value: String) {
    match key {
        "spec_tree" => paths.spec_tree = value,
        "reference_tree" => paths.reference_tree = value,
        "decisions" => paths.decisions = value,
        "spec_index" => paths.spec_index = value,
        "reference_index" => paths.reference_index = value,
        "quality" => paths.quality = value,
        "coverage" => paths.coverage = value,
        _ => {}
    }
}

/// Python `runtime_paths(cfg)`: repo-relative prefixes that exist only at runtime.
pub(crate) fn runtime_paths(cfg: Option<&Value>) -> Vec<String> {
    let Some(docs) = get_object(cfg, "docs") else {
        return Vec::new();
    };
    let entries = match docs.get("runtime_paths") {
        Some(Value::Array(items)) => items.clone(),
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for entry in entries {
        let Value::String(text) = entry else {
            continue;
        };
        let raw = py_strip(&text);
        if raw.is_empty() {
            continue;
        }
        if is_absolute(raw) || raw.starts_with('~') || raw.split('/').any(|part| part == "..") {
            continue;
        }
        let path = repo_path(raw);
        if path.is_empty() {
            continue;
        }
        out.push(format!("{}/", path.trim_end_matches('/')));
    }
    out
}

/// Python `in_archive(path, cfg)`.
pub(crate) fn in_archive(path: &str, cfg: Option<&Value>) -> bool {
    let tree = docs_paths(cfg)
        .reference_tree
        .trim_end_matches('/')
        .to_string();
    !tree.is_empty() && path.starts_with(&format!("{tree}/archive/"))
}

// --------------------------------------------------------------------------- ecosystem + commands

/// Python `ECOSYSTEM_MANIFESTS`.
const ECOSYSTEM_MANIFESTS: [(&str, &[&str]); 7] = [
    ("cargo", &["Cargo.toml"]),
    (
        "python",
        &[
            "pyproject.toml",
            "setup.py",
            "setup.cfg",
            "requirements.txt",
            "pytest.ini",
            "tox.ini",
            "mypy.ini",
            "ruff.toml",
            ".ruff.toml",
            "poetry.lock",
            "uv.lock",
        ],
    ),
    ("go", &["go.mod"]),
    ("ruby", &["Gemfile", "Rakefile"]),
    ("php", &["composer.json"]),
    ("elixir", &["mix.exs"]),
    ("swift", &["Package.swift"]),
];

/// Python `ECOSYSTEM_TOOLS`.
const ECOSYSTEM_TOOLS: [(&str, &[&str]); 10] = [
    ("cargo", &["cargo", "rustc", "rustup", "rustfmt"]),
    (
        "python",
        &[
            "python",
            "python3",
            "pytest",
            "ruff",
            "mypy",
            "pyright",
            "tox",
            "uv",
            "poetry",
            "pip",
            "pip-audit",
            "deptry",
            "bandit",
            "black",
            "flake8",
        ],
    ),
    (
        "go",
        &["go", "gofmt", "goimports", "govulncheck", "go-licenses"],
    ),
    ("dotnet", &["dotnet"]),
    ("ruby", &["bundle", "rake", "rubocop", "rspec"]),
    ("php", &["composer", "phpunit", "phpstan"]),
    ("elixir", &["mix", "elixir"]),
    ("swift", &["swift", "xcodebuild"]),
    ("gradle", &["gradle", "gradlew"]),
    ("maven", &["mvn", "mvnw"]),
];

const INTERPRETERS: [&str; 10] = [
    "python", "python3", "node", "bash", "sh", "deno", "bun", "ruby", "perl", "pwsh",
];

/// Python `ecosystem_tools(root)`.
pub(crate) fn ecosystem_tools(root: &Path) -> Vec<&'static str> {
    let mut tools: Vec<&'static str> = Vec::new();
    for (family, manifests) in ECOSYSTEM_MANIFESTS {
        if manifests.iter().any(|name| root.join(name).is_file()) {
            if let Some((_, family_tools)) =
                ECOSYSTEM_TOOLS.iter().find(|(name, _)| *name == family)
            {
                tools.extend_from_slice(family_tools);
            }
        }
    }
    let names: Vec<String> = std::fs::read_dir(root)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    if names
        .iter()
        .any(|name| name.ends_with(".sln") || name.ends_with(".csproj"))
    {
        tools.extend_from_slice(ECOSYSTEM_TOOLS[3].1);
    }
    if names
        .iter()
        .any(|name| name.ends_with(".gradle") || name.ends_with(".gradle.kts"))
        || names.iter().any(|name| name == "gradlew")
    {
        tools.extend_from_slice(ECOSYSTEM_TOOLS[8].1);
    }
    if names.iter().any(|name| name == "mvnw") {
        tools.extend_from_slice(ECOSYSTEM_TOOLS[9].1);
    }
    tools
}

/// Python `command_resolves(root, command, cfg)`: `Some(true/false)` resolved, `None` unverifiable.
pub(crate) fn command_resolves(root: &Path, command: &str, cfg: Option<&Value>) -> Option<bool> {
    let text = py_strip(strip_chars(py_strip(command), "`"));
    if text.is_empty() {
        return None;
    }
    for known in configured_commands(cfg) {
        if text == py_strip(&known) {
            return Some(true);
        }
    }
    if let Some(script) = npm_script_command(text) {
        let scripts = manifest_scripts(root);
        return Some(
            scripts
                .as_ref()
                .is_some_and(|scripts| scripts.iter().any(|name| name == script)),
        );
    }
    if let Some(target) = make_command(text) {
        let targets = make_targets(root);
        return Some(
            targets
                .as_ref()
                .is_some_and(|targets| targets.iter().any(|known| known == target)),
        );
    }
    if let Some(recipe) = just_command(text) {
        let recipes = just_recipes(root);
        return Some(
            recipes
                .as_ref()
                .is_some_and(|recipes| recipes.iter().any(|known| known == recipe)),
        );
    }
    let parts: Vec<&str> = text.split_whitespace().collect();
    let raw = parts.first().copied()?;
    if raw.starts_with('/') || raw.starts_with('~') || raw.split('/').any(|part| part == "..") {
        return None;
    }
    let first = repo_path(raw);
    if raw.contains('/')
        || raw.ends_with(".py")
        || raw.ends_with(".sh")
        || raw.ends_with(".js")
        || raw.ends_with(".mjs")
    {
        return Some(root.join(first).exists());
    }
    let tool = raw.rsplit('/').next().unwrap_or(raw);
    if INTERPRETERS.contains(&tool) {
        if let Some(candidate) = parts.get(1) {
            if !candidate.starts_with('-')
                && !candidate.starts_with('/')
                && !candidate.starts_with('~')
                && !candidate.split('/').any(|part| part == "..")
            {
                return Some(root.join(repo_path(candidate)).exists());
            }
        }
    }
    if ecosystem_tools(root).contains(&tool) {
        return Some(true);
    }
    None
}

/// `^(?:npm|pnpm|yarn)\s+(?:run\s+)?([A-Za-z0-9:_./-]+)` on the whole command.
fn npm_script_command(text: &str) -> Option<&str> {
    for tool in ["npm", "pnpm", "yarn"] {
        let Some(rest) = text.strip_prefix(tool) else {
            continue;
        };
        let mut cursor = text.len() - rest.len();
        let whitespace_start = cursor;
        cursor = skip_space(text, cursor);
        if cursor == whitespace_start {
            continue;
        }
        if text[cursor..].starts_with("run") {
            let after = cursor + 3;
            let whitespace_end = skip_space(text, after);
            if whitespace_end > after {
                cursor = whitespace_end;
            }
        }
        let start = cursor;
        while cursor < text.len()
            && (text.as_bytes()[cursor].is_ascii_alphanumeric()
                || matches!(text.as_bytes()[cursor], b':' | b'_' | b'.' | b'/' | b'-'))
        {
            cursor += 1;
        }
        if cursor > start {
            return Some(&text[start..cursor]);
        }
    }
    None
}

/// `^make\s+([A-Za-z0-9_.-]+)`.
fn make_command(text: &str) -> Option<&str> {
    leading_tool_argument(text, "make", "._-")
}

/// `^just\s+([A-Za-z0-9_.-]+)`.
fn just_command(text: &str) -> Option<&str> {
    leading_tool_argument(text, "just", "._-")
}

fn leading_tool_argument<'a>(text: &'a str, tool: &str, extra: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(tool)?;
    let mut cursor = text.len() - rest.len();
    let whitespace_start = cursor;
    cursor = skip_space(text, cursor);
    if cursor == whitespace_start {
        return None;
    }
    let start = cursor;
    while cursor < text.len()
        && (text.as_bytes()[cursor].is_ascii_alphanumeric()
            || extra.contains(text.as_bytes()[cursor] as char))
    {
        cursor += 1;
    }
    (cursor > start).then_some(&text[start..cursor])
}

fn skip_space(text: &str, mut index: usize) -> usize {
    while let Some(character) = text[index..].chars().next() {
        if !crate::pyjson::python_isspace(character) {
            break;
        }
        index += character.len_utf8();
    }
    index
}

/// Python `manifest_scripts(root)`: package.json scripts, `None` without a package.json.
pub(crate) fn manifest_scripts(root: &Path) -> Option<Vec<String>> {
    let text = read_text(&root.join("package.json"))?;
    if text.is_empty() {
        return None;
    }
    let Ok(data) = serde_json::from_str::<Value>(&text) else {
        return Some(Vec::new());
    };
    let Some(Value::Object(object)) = Some(&data) else {
        return Some(Vec::new());
    };
    match object.get("scripts") {
        Some(Value::Object(scripts)) => Some(scripts.keys().cloned().collect()),
        _ => Some(Vec::new()),
    }
}

/// Python `make_targets(root)`.
pub(crate) fn make_targets(root: &Path) -> Option<Vec<String>> {
    let text = read_text(&root.join("Makefile")).or_else(|| read_text(&root.join("makefile")))?;
    let mut targets = Vec::new();
    for line in super::text::python_splitlines(&text) {
        let bytes = line.as_bytes();
        let mut index = 0;
        while index < bytes.len()
            && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'_' | b'.' | b'-'))
        {
            index += 1;
        }
        if index > 0 {
            let mut after = index;
            while after < bytes.len() && crate::pyjson::python_isspace(bytes[after] as char) {
                after += 1;
            }
            if bytes.get(after) == Some(&b':') {
                targets.push(line[..index].to_string());
            }
        }
    }
    Some(targets)
}

/// Python `just_recipes(root)`.
pub(crate) fn just_recipes(root: &Path) -> Option<Vec<String>> {
    let text = read_text(&root.join("justfile")).or_else(|| read_text(&root.join("Justfile")))?;
    let mut recipes = Vec::new();
    for line in super::text::python_splitlines(&text) {
        let bytes = line.as_bytes();
        let mut index = if bytes.first() == Some(&b'@') { 1 } else { 0 };
        let start = index;
        while index < bytes.len()
            && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'_' | b'-'))
        {
            index += 1;
        }
        if index == start {
            continue;
        }
        let name = line[start..index].to_string();
        let rest = &line[index..];
        let matched = if rest.starts_with(':') {
            true
        } else {
            let trimmed = rest.trim_start_matches(crate::pyjson::python_isspace);
            trimmed.len() != rest.len() && trimmed.contains(':')
        };
        if matched {
            recipes.push(name);
        }
    }
    Some(recipes)
}

/// Python `lane_texts(root, cfg)`.
pub(crate) fn lane_texts(root: &Path, cfg: Option<&Value>) -> Vec<String> {
    let mut texts: Vec<String> = configured_commands(cfg);
    for folder in HOST_WORKFLOW_DIRS {
        let base = root.join(folder);
        if !base.is_dir() {
            continue;
        }
        let mut names: Vec<String> = std::fs::read_dir(&base)
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok())
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        for name in names {
            if name.ends_with(".yml") || name.ends_with(".yaml") {
                if let Some(text) = read_text(&base.join(&name)) {
                    if !text.is_empty() {
                        texts.push(text);
                    }
                }
            }
        }
    }
    for name in UNMODELLED_CI {
        if let Some(text) = read_text(&root.join(name)) {
            if !text.is_empty() {
                texts.push(text);
            }
        }
    }
    texts
}

/// Python `lane_runs(command, texts, configured)`.
pub(crate) fn lane_runs(command: &str, texts: &[String], configured: &[String]) -> bool {
    let command = py_strip(command);
    if command.is_empty() {
        return false;
    }
    if configured.iter().any(|lane| command == py_strip(lane)) {
        return true;
    }
    texts
        .iter()
        .any(|text| super::text::contains_whole_command(text, command))
}

// --------------------------------------------------------------------------- git-tracked files

/// Python `tracked_files(root)`: `git ls-files` when this is a git repo, otherwise a filtered walk.
pub(crate) fn tracked_files(root: &Path) -> Vec<String> {
    if let Some(files) = git_tracked_files(root) {
        return files;
    }
    walk_files(root)
}

fn git_tracked_files(root: &Path) -> Option<Vec<String>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .arg("ls-files")
        .arg("-z")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .ok()?;
    if !output.status.success() || output.stdout.is_empty() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    Some(
        text.split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

fn walk_files(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    walk_directory(root, &mut |path| files.push(path));
    files
}

/// Python `os.walk(root)` order (readdir order, depth-first, filtered by `SKIP_DIRS`).
pub(crate) fn walk_directory(root: &Path, visit: &mut dyn FnMut(String)) {
    fn recurse(current: &Path, root: &Path, visit: &mut dyn FnMut(String)) {
        let Ok(entries) = std::fs::read_dir(current) else {
            return;
        };
        let mut directories = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                directories.push(path);
            } else {
                visit(super::text::rel(root, &path));
            }
        }
        for directory in directories {
            recurse(&directory, root, visit);
        }
    }
    recurse(root, root, visit);
}

// --------------------------------------------------------------------------- framework docs

/// Python `framework_docs(root, cfg)`: the documents the drift checks read.
pub(crate) fn framework_docs(root: &Path, cfg: Option<&Value>) -> Vec<String> {
    let tracked = tracked_files(root);
    let tracked_set: std::collections::HashSet<&str> = tracked.iter().map(String::as_str).collect();
    let paths = docs_paths(cfg);
    let mut docs: Vec<String> = vec![AGENTS_FILE.to_string(), format!("{SKILLS_DIR}/README.md")];
    let skills_root = root.join(SKILLS_DIR);
    if skills_root.is_dir() {
        let mut names: Vec<String> = std::fs::read_dir(&skills_root)
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok())
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        for name in names {
            if skills_root.join(&name).join("SKILL.md").is_file() {
                docs.push(format!("{SKILLS_DIR}/{name}/SKILL.md"));
            }
        }
    }
    docs.push("CONTRIBUTING.md".to_string());
    docs.push("docs/README.md".to_string());
    for path in [
        &paths.spec_index,
        &paths.reference_index,
        &paths.quality,
        &paths.coverage,
    ] {
        if !path.is_empty() {
            docs.push(path.clone());
        }
    }
    for tree in [&paths.spec_tree, &paths.reference_tree, &paths.decisions] {
        if tree.is_empty() {
            continue;
        }
        let prefix = format!("{}/", tree.trim_end_matches('/'));
        let mut matching: Vec<String> = tracked
            .iter()
            .filter(|path| path.starts_with(&prefix) && path.ends_with(".md"))
            .cloned()
            .collect();
        matching.sort();
        docs.extend(matching);
    }
    let mut out = Vec::new();
    for path in docs {
        if out.contains(&path) {
            continue;
        }
        if in_archive(&path, cfg) {
            continue;
        }
        if tracked_set.contains(path.as_str()) || root.join(&path).is_file() {
            out.push(path);
        }
    }
    out
}

// --------------------------------------------------------------------------- dates

/// A calendar date (`datetime.date`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Date {
    pub year: i32,
    pub month: i32,
    pub day: i32,
}

impl Date {
    fn to_days(self) -> i64 {
        // Howard Hinnant's `days_from_civil` (proleptic Gregorian, epoch 1970-01-01).
        let year = i64::from(self.year - i32::from(self.month <= 2));
        let era = if year >= 0 { year } else { year - 399 } / 400;
        let year_of_era = year - era * 400;
        let month = i64::from(self.month);
        let day = i64::from(self.day);
        let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * 146_097 + day_of_era - 719_468
    }

    fn from_days(days: i64) -> Date {
        let days = days + 719_468;
        let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
        let day_of_era = days - era * 146_097;
        let year_of_era =
            (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let year = year_of_era + era * 400;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_part = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_part + 2) / 5 + 1;
        let month = month_part + if month_part < 10 { 3 } else { -9 };
        Date {
            year: (year + i64::from(month <= 2)) as i32,
            month: month as i32,
            day: day as i32,
        }
    }
}

/// Python `datetime.date.fromisoformat(text)` for canonical `YYYY-MM-DD` strings.
pub(crate) fn parse_iso_date(text: &str) -> Option<Date> {
    let bytes = text.as_bytes();
    if !super::text::is_date_text(text) {
        return None;
    }
    let year: i32 = text[..4].parse().ok()?;
    let month: i32 = text[5..7].parse().ok()?;
    let day: i32 = text[8..10].parse().ok()?;
    let _ = bytes;
    if !(1..=12).contains(&month) {
        return None;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    (year >= 1 && (1..=days_in_month).contains(&day)).then_some(Date { year, month, day })
}

/// Python `datetime.date.today()` (local date; `date +%F` mirrors the Python process).
pub(crate) fn today() -> Date {
    if let Some(date) = command_date() {
        return date;
    }
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    Date::from_days(seconds.div_euclid(86_400))
}

fn command_date() -> Option<Date> {
    let output = Command::new("date").arg("+%Y-%m-%d").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    parse_iso_date(py_strip(&text))
}

/// Python `(today - entry_date).days`.
pub(crate) fn days_between(today: Date, entry: Date) -> i64 {
    today.to_days() - entry.to_days()
}

// --------------------------------------------------------------------------- git commits

/// Python `_known_commit(root, sha)`: `None` when a commit cannot be probed.
pub(crate) fn known_commit(root: &Path, sha: &str) -> Option<bool> {
    let git_dir = root.join(".git");
    if !git_dir.is_dir() || git_dir.join("shallow").is_file() {
        return None;
    }
    let status = Command::new("git")
        .arg("cat-file")
        .arg("-e")
        .arg(format!("{sha}^{{commit}}"))
        .current_dir(root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    Some(status.success())
}

// --------------------------------------------------------------------------- rule menus

/// Python `known_menu_ids(skill_dir)`.
pub(crate) fn known_menu_ids(skill_dir: &Path) -> Option<std::collections::BTreeSet<String>> {
    let references = skill_dir.join("references");
    let mut paths: Vec<std::path::PathBuf> = std::fs::read_dir(&references)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|extension| extension == "md"))
                .collect()
        })
        .unwrap_or_default();
    paths.sort();
    let mut found = std::collections::BTreeSet::new();
    for path in paths {
        let text = read_text(&path)?;
        found.extend(menu_ids_bold(&text));
        found.extend(menu_ids_cell(&text));
    }
    if found.is_empty() {
        None
    } else {
        Some(found)
    }
}

fn menu_ids_bold(text: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0;
    while index + 2 < bytes.len() {
        if !text.is_char_boundary(index) {
            index += 1;
            continue;
        }
        if text[index..].starts_with("**") {
            let start = index + 2;
            let mut letters = start;
            while letters < bytes.len()
                && bytes[letters].is_ascii_uppercase()
                && letters - start < 4
            {
                letters += 1;
            }
            if letters > start
                && bytes.get(letters) == Some(&b'-')
                && bytes.get(letters + 1).is_some_and(u8::is_ascii_digit)
                && bytes.get(letters + 2).is_some_and(u8::is_ascii_digit)
                && text[letters + 3..].starts_with("**")
            {
                ids.push(text[start..letters + 3].to_string());
                index = letters + 5;
                continue;
            }
        }
        index += 1;
    }
    ids
}

fn menu_ids_cell(text: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'|' {
            index += 1;
            continue;
        }
        let mut cursor = index + 1;
        while cursor < bytes.len() && crate::pyjson::python_isspace(bytes[cursor] as char) {
            cursor += 1;
        }
        if bytes.get(cursor) == Some(&b'`') {
            cursor += 1;
        }
        let start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_uppercase() && cursor - start < 4 {
            cursor += 1;
        }
        if cursor > start
            && bytes.get(cursor) == Some(&b'-')
            && bytes.get(cursor + 1).is_some_and(u8::is_ascii_digit)
            && bytes.get(cursor + 2).is_some_and(u8::is_ascii_digit)
        {
            let end = cursor + 3;
            let mut after = end;
            if bytes.get(after) == Some(&b'`') {
                after += 1;
            }
            while after < bytes.len() && crate::pyjson::python_isspace(bytes[after] as char) {
                after += 1;
            }
            if bytes.get(after) == Some(&b'|') {
                ids.push(text[start..end].to_string());
                index = after + 1;
                continue;
            }
        }
        index += 1;
    }
    ids
}
