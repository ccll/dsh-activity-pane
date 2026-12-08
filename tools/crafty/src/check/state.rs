//! Generation-state helpers for `crafty check`.
//!
//! Python `crafty_check.py` records what crafty wrote into `.crafty.json` (`generation`) and the
//! repo-mode check surfaces edits to managed artifacts. `check state` reads that record (and
//! `check state --write` writes it), still byte-compatible with the Python tool until Phase F.

use std::path::Path;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::check::config::{self, AGENTS_FILE, SKILLS_DIR};
use crate::check::json::Json;
use crate::check::text::{self, read_text, rel};
use crate::check::Report;

pub(crate) const STATE_KEY: &str = "generation";
pub(crate) const MANAGED_ARTIFACTS: [&str; 3] = [
    "AGENTS.md",
    "tools/crafty/Cargo.toml",
    ".githooks/pre-commit",
];

/// Python `sha256_text(text)`.
fn sha256_text(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Python `managed_block(text)`: the text between the `crafty:begin`/`crafty:end` markers.
fn managed_block(text: &str) -> Option<String> {
    let begin_end = find_comment_end(text, "crafty:begin")?;
    let tail = &text[begin_end..];
    let end_start = find_comment_start(tail, "crafty:end")?;
    Some(trimmed_block(&tail[..end_start]))
}

/// Python `re.search(r"<!--\s*crafty:begin[^\n]*-->", text)` end offset.
fn find_comment_end(text: &str, marker: &str) -> Option<usize> {
    let mut search = 0;
    while let Some(offset) = text[search..].find("<!--") {
        let absolute = search + offset;
        let rest = &text[absolute + 4..];
        let trimmed = rest.trim_start_matches(crate::pyjson::python_isspace);
        if !trimmed.starts_with(marker) {
            search = absolute + 4;
            continue;
        }
        let after_marker = absolute + 4 + (rest.len() - trimmed.len()) + marker.len();
        let line_end = text[after_marker..]
            .find('\n')
            .map_or(text.len(), |index| after_marker + index);
        let line = &text[after_marker..line_end];
        if let Some(end) = line.find("-->") {
            return Some(after_marker + end + 3);
        }
        search = absolute + 4;
    }
    None
}

/// Python `re.search(r"<!--\s*crafty:end\s*-->", text)` start offset.
fn find_comment_start(text: &str, marker: &str) -> Option<usize> {
    let mut search = 0;
    while let Some(offset) = text[search..].find("<!--") {
        let absolute = search + offset;
        let rest = &text[absolute + 4..];
        let trimmed = rest.trim_start_matches(crate::pyjson::python_isspace);
        if !trimmed.starts_with(marker) {
            search = absolute + 4;
            continue;
        }
        let after_marker = absolute + 4 + (rest.len() - trimmed.len()) + marker.len();
        let trailing = text[after_marker..].trim_start_matches(crate::pyjson::python_isspace);
        if trailing.starts_with("-->") {
            return Some(absolute);
        }
        search = absolute + 4;
    }
    None
}

fn trimmed_block(text: &str) -> String {
    text.trim_matches(crate::pyjson::python_isspace).to_string()
}

/// Python `framework_artifacts(root)`.
pub(crate) fn framework_artifacts(root: &Path) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for name in MANAGED_ARTIFACTS {
        if root.join(name).is_file() {
            found.push(name.to_string());
        }
    }
    if root.join("CLAUDE.md").is_file() {
        found.push("CLAUDE.md".to_string());
    }
    let skills_root = root.join(SKILLS_DIR);
    if skills_root.is_dir() {
        if skills_root.join("README.md").is_file() {
            found.push(format!("{SKILLS_DIR}/README.md"));
        }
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
                found.push(format!("{SKILLS_DIR}/{name}/SKILL.md"));
            }
        }
    }
    for host in [".github", ".gitea"] {
        let base = root.join(host);
        if !base.is_dir() {
            continue;
        }
        let mut paths: Vec<String> = Vec::new();
        walk_files(&base, root, &mut paths);
        pick_host_files(&base, host, root, &mut paths, &mut found);
    }
    found.sort();
    found.dedup();
    found
}

fn walk_files(current: &Path, root: &Path, out: &mut Vec<String>) {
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
            out.push(rel(root, &entry.path()));
        }
    }
    for directory in directories {
        walk_files(&directory, root, out);
    }
}

fn pick_host_files(
    _base: &Path,
    _host: &str,
    _root: &Path,
    paths: &mut Vec<String>,
    found: &mut Vec<String>,
) {
    paths.sort();
    for path in paths.drain(..) {
        let name = path.rsplit('/').next().unwrap_or("");
        // Extension-less host files (`CODEOWNERS`) are generated framework artifacts too; a label
        // view is a host-local file and stays out of the generation record.
        if (name.ends_with(".yml")
            || name.ends_with(".yaml")
            || name.ends_with(".md")
            || name == "CODEOWNERS")
            && name != "labels.md"
        {
            found.push(path);
        }
    }
}

/// Python `contract_fingerprint(skill_dir)`.
pub(crate) fn contract_fingerprint(skill_dir: Option<&Path>) -> Option<String> {
    let skill_dir = skill_dir?;
    let mut parts: Vec<String> = Vec::new();
    for sub in ["references", "templates", "scripts"] {
        let base = skill_dir.join(sub);
        if !base.is_dir() {
            continue;
        }
        let mut paths: Vec<String> = Vec::new();
        walk_dirs_sorted(&base, skill_dir, &mut paths);
        for relative in paths {
            let data = std::fs::read(skill_dir.join(&relative)).ok()?;
            parts.push(format!("{relative}\0{}", sha256_text_bytes(&data)));
        }
    }
    let skill_md = skill_dir.join("SKILL.md");
    if skill_md.is_file() {
        let data = std::fs::read(&skill_md).ok()?;
        parts.push(format!("SKILL.md\0{}", sha256_text_bytes(&data)));
    }
    if parts.is_empty() {
        return None;
    }
    Some(sha256_text(&parts.join("\n")))
}

fn walk_dirs_sorted(base: &Path, skill_dir: &Path, out: &mut Vec<String>) {
    fn recurse(current: &Path, skill_dir: &Path, out: &mut Vec<String>) {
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
                if !config::SKIP_DIRS.contains(&name.as_str()) {
                    directories.push((name, entry.path()));
                }
            } else {
                names.push(name);
            }
        }
        directories.sort_by(|left, right| left.0.cmp(&right.0));
        names.sort();
        for name in names {
            out.push(rel(skill_dir, &current.join(name)));
        }
        for (_, directory) in directories {
            recurse(&directory, skill_dir, out);
        }
    }
    recurse(base, skill_dir, out);
}

fn sha256_text_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    format!("{:x}", hasher.finalize())
}

/// Python `write_config(root, cfg)`: write the config back, surfacing filesystem errors with the
/// path so a failed `state --write` cannot print success.
pub(crate) fn write_config(root: &Path, cfg: &Value) -> Result<(), String> {
    let payload = super::json::pretty_dumps(&super::json::Json::from_serde(cfg));
    let path = root.join(".crafty.json");
    std::fs::write(&path, format!("{payload}\n"))
        .map_err(|error| crate::pyjson::python_os_error(&error, &text::path_string(&path)))
}

/// Python `datetime.datetime.now().astimezone().isoformat(timespec="seconds")`.
fn timestamp() -> String {
    if let Ok(output) = std::process::Command::new("date")
        .arg("+%Y-%m-%dT%H:%M:%S%:z")
        .output()
    {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !text.is_empty() {
                return text;
            }
        }
    }
    "1970-01-01T00:00:00+00:00".to_string()
}

/// Python `state_write(root, cfg=None, skill_dir=None, version=None)`.
pub(crate) fn state_write(
    root: &Path,
    cfg: Option<&Value>,
    skill_dir: Option<&Path>,
    version: Option<&str>,
) -> Result<Value, String> {
    let mut config: Value = match cfg {
        Some(value) if value.is_object() => value.clone(),
        _ => serde_json::json!({"version": 1}),
    };
    let object = config.as_object_mut().expect("state config is an object");
    let previous = object
        .get(STATE_KEY)
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let mut artifacts = Map::new();
    for path in framework_artifacts(root) {
        let Some(text) = read_text(&root.join(&path)) else {
            continue;
        };
        let normalized = text.replace("\r\n", "\n");
        let mut entry = Map::new();
        entry.insert(
            "sha256".to_string(),
            Value::String(sha256_text(&normalized)),
        );
        if path == AGENTS_FILE {
            let managed = managed_block(&text).map(|block| sha256_text(&block));
            entry.insert(
                "managed_sha256".to_string(),
                managed.map(Value::String).unwrap_or(Value::Null),
            );
        }
        artifacts.insert(path, Value::Object(entry));
    }
    let skill_version = version
        .map(str::to_string)
        .or_else(|| {
            previous
                .get("skill_version")
                .and_then(|value| value.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "unknown".to_string());
    let contract: Value = match contract_fingerprint(skill_dir) {
        Some(fingerprint) => Value::String(fingerprint),
        None => previous.get("contract").cloned().unwrap_or(Value::Null),
    };
    let state = serde_json::json!({
        "skill_version": skill_version,
        "contract": contract,
        "written": timestamp(),
        "artifacts": Value::Object(artifacts),
    });
    object.insert(STATE_KEY.to_string(), state.clone());
    write_config(root, &config)?;
    Ok(state)
}

/// Python `json.dumps({"ok": True, "written": state})` view of [`state_write`]'s result: the state
/// dict's insertion order (`skill_version`, `contract`, `written`, `artifacts`) and the per-artifact
/// order (`sha256` before `managed_sha256`) are part of the printed payload, so rebuild the ordered
/// tree instead of relying on serde's sorted maps.
pub(crate) fn state_json(state: &Value) -> Json {
    let artifacts = state
        .get("artifacts")
        .and_then(|value| value.as_object())
        .map(|artifacts| {
            Json::Object(
                artifacts
                    .iter()
                    .map(|(path, entry)| {
                        let entry = entry.as_object();
                        let mut fields = Vec::new();
                        for key in ["sha256", "managed_sha256"] {
                            if let Some(value) = entry.and_then(|entry| entry.get(key)) {
                                fields.push((key.to_string(), Json::from_serde(value)));
                            }
                        }
                        (path.clone(), Json::Object(fields))
                    })
                    .collect(),
            )
        })
        .unwrap_or_else(|| Json::Object(Vec::new()));
    let field = |name: &str| state.get(name).map(Json::from_serde).unwrap_or(Json::Null);
    Json::Object(vec![
        ("skill_version".to_string(), field("skill_version")),
        ("contract".to_string(), field("contract")),
        ("written".to_string(), field("written")),
        ("artifacts".to_string(), artifacts),
    ])
}

/// Python `generated_prefix_match(cfg, path)`.
fn generated_prefix_match(cfg: Option<&Value>, path: &str) -> bool {
    let Some(cfg) = cfg.and_then(|value| value.as_object()) else {
        return false;
    };
    let Some(Value::Array(prefixes)) = cfg.get("generated_paths") else {
        return false;
    };
    for prefix in prefixes {
        let prefix = text::py_strip(&crate::pyjson::py_str(prefix))
            .trim_end_matches('/')
            .to_string();
        if !prefix.is_empty() && (path == prefix || path.starts_with(&format!("{prefix}/"))) {
            return true;
        }
    }
    false
}

/// Python `artifact_ownership(cfg, path)`.
fn artifact_ownership(cfg: Option<&Value>, path: &str) -> Option<&'static str> {
    if generated_prefix_match(cfg, path) {
        return Some("generated");
    }
    if MANAGED_ARTIFACTS.contains(&path) {
        return Some("managed");
    }
    if path.starts_with(&format!("{SKILLS_DIR}/"))
        && path.ends_with("/SKILL.md")
        && path.matches('/').count() == 3
    {
        let installed = cfg
            .and_then(|value| value.as_object())
            .and_then(|object| object.get("framework_skills"));
        let installed = installed?;
        let name = path.split('/').nth(2).unwrap_or("");
        let listed = match installed {
            Value::Array(items) => items
                .iter()
                .any(|item| matches!(item, Value::String(text) if text == name)),
            _ => false,
        };
        return Some(if listed { "framework" } else { "project" });
    }
    Some("framework")
}

/// Python `state_check(root, cfg=None, skill_dir=None, strict=False)`.
pub(crate) fn state_check(
    root: &Path,
    cfg: Option<&Value>,
    skill_dir: Option<&Path>,
    strict: bool,
) -> Report {
    let mut report = Report::new();
    let Some(cfg_value) = cfg else {
        report.warn(
            ".crafty.json",
            "missing or unreadable: no generation record",
        );
        return report;
    };
    let Some(config_object) = cfg_value.as_object() else {
        report.warn(
            ".crafty.json",
            "missing or unreadable: no generation record",
        );
        return report;
    };
    let Some(state) = config_object
        .get(STATE_KEY)
        .filter(|value| crate::check::text::truthy(value))
    else {
        report.warn(
            STATE_KEY,
            "no generation record yet: re-run /crafty to record it",
        );
        return report;
    };
    let recorded = state
        .get("artifacts")
        .and_then(|value| value.as_object())
        .cloned()
        .unwrap_or_default();
    let current = framework_artifacts(root);
    let mut recorded_paths: Vec<String> = recorded.keys().cloned().collect();
    recorded_paths.sort();
    for path in recorded_paths {
        let text = read_text(&root.join(&path));
        let Some(text) = text else {
            if artifact_ownership(cfg, &path) == Some("project") {
                report
                    .info_array("project_owned_deleted")
                    .push(super::json::Json::string(&path));
            } else {
                report.error(&path, "recorded by crafty, now missing");
            }
            continue;
        };
        let digest = sha256_text(&text.replace("\r\n", "\n"));
        let entry = recorded.get(&path).cloned().unwrap_or_default();
        if Some(digest.as_str()) == entry.get("sha256").and_then(|value| value.as_str()) {
            continue;
        }
        if MANAGED_ARTIFACTS.contains(&path.as_str()) {
            if let Some(expected) = entry.get("managed_sha256").and_then(|value| value.as_str()) {
                let block = if path == AGENTS_FILE {
                    managed_block(&text)
                } else {
                    Some(text.clone())
                };
                if block
                    .as_deref()
                    .is_some_and(|block| sha256_text(block) == expected)
                {
                    report
                        .info_array("edited_outside_managed_block")
                        .push(super::json::Json::string(&path));
                    continue;
                }
            }
        }
        match artifact_ownership(cfg, &path) {
            Some("project") => report
                .info_array("project_owned_edits")
                .push(super::json::Json::string(&path)),
            None => report.warn(
                &path,
                "modified since crafty wrote it (create-once): template-backed framework files are re-rendered; project-owned content is left untouched",
            ),
            Some("managed") => report.warn(
                &path,
                "modified since crafty wrote it (managed): the next /crafty re-renders it from the current template and drops this edit",
            ),
            Some("generated") => report.warn(
                &path,
                "modified since crafty re-vendored it (generated): the next /crafty re-vendors it byte-for-byte and drops this edit",
            ),
            _ => report.warn(
                &path,
                "modified since crafty wrote it (framework): the next /crafty re-renders it from the current template and drops this edit",
            ),
        }
    }
    let current_set: std::collections::BTreeSet<&String> = current.iter().collect();
    let recorded_set: std::collections::BTreeSet<&String> = recorded.keys().collect();
    for path in current_set.difference(&recorded_set) {
        report
            .info_array("not_yet_recorded")
            .push(super::json::Json::string(*path));
    }
    if let Some(skill_dir) = skill_dir {
        if let (Some(new_contract), Some(old_contract)) = (
            contract_fingerprint(Some(skill_dir)),
            state.get("contract").and_then(|value| value.as_str()),
        ) {
            if new_contract != old_contract {
                let skill_version = state
                    .get("skill_version")
                    .and_then(|value| value.as_str())
                    .unwrap_or("unknown");
                report.warn(
                    STATE_KEY,
                    format!(
                        "the crafty skill changed (contract {} -> {}): this project is on {skill_version}",
                        &old_contract[..old_contract.len().min(12)],
                        &new_contract[..new_contract.len().min(12)]
                    ),
                );
            }
        } else if contract_fingerprint(Some(skill_dir)).is_some()
            && state.get("contract").is_none_or(|value| value.is_null())
        {
            report.info_set(
                "contract",
                super::json::Json::string("recorded without a fingerprint; next write records one"),
            );
        }
    }
    if strict {
        let promoted: Vec<crate::check::Problem> = report
            .warnings
            .iter()
            .filter(|item| {
                matches!(
                    artifact_ownership(cfg, &item.path),
                    Some("managed" | "framework")
                )
            })
            .cloned()
            .collect();
        report.errors.extend(promoted.iter().cloned());
        report
            .warnings
            .retain(|item| !promoted.iter().any(|promoted| promoted == item));
    }
    report
}

/// Python repo-mode `check_state`.
pub(crate) fn check_state(report: &mut Report, root: &Path, cfg: Option<&Value>) {
    let Some(config_object) = cfg.and_then(|value| value.as_object()) else {
        report.warn(
            STATE_KEY,
            "no generation record: the next /crafty run will record contract and file digests",
        );
        return;
    };
    let Some(state) = config_object
        .get(STATE_KEY)
        .filter(|value| text::truthy(value))
    else {
        report.warn(
            STATE_KEY,
            "no generation record: the next /crafty run will record contract and file digests",
        );
        return;
    };
    let recorded = state
        .get("artifacts")
        .and_then(|value| value.as_object())
        .cloned()
        .unwrap_or_default();
    for path in MANAGED_ARTIFACTS {
        if !recorded.contains_key(path) {
            continue;
        }
        let text = read_text(&root.join(path));
        let Some(text) = text else {
            report.warn(path, "recorded by crafty, now missing");
            continue;
        };
        let entry = recorded.get(path).cloned().unwrap_or_default();
        if path == AGENTS_FILE {
            let expected = entry
                .get("managed_sha256")
                .and_then(|value| value.as_str())
                .map(str::to_string);
            let block = managed_block(&text);
            if let Some(expected) = expected {
                match block {
                    None => report.warn(
                        AGENTS_FILE,
                        "the crafty markers are gone; /crafty cannot tell its block from the project's edits — restore the markers or re-run /crafty",
                    ),
                    Some(block) if sha256_text(&block) != expected => report.warn(
                        AGENTS_FILE,
                        "the crafty-managed block was edited; /crafty owns it — the next refresh re-renders it from the current template; move the edit outside the markers or into project content",
                    ),
                    Some(_) => {}
                }
            } else if Some(sha256_text(&text.replace("\r\n", "\n")).as_str())
                != entry.get("sha256").and_then(|value| value.as_str())
            {
                report.warn(
                    AGENTS_FILE,
                    "edited since crafty wrote it; the next /crafty re-renders it from the current template and drops this edit",
                );
            }
        } else if Some(sha256_text(&text.replace("\r\n", "\n")).as_str())
            != entry.get("sha256").and_then(|value| value.as_str())
        {
            report.warn(
                path,
                "edited since crafty wrote it; the next /crafty re-renders it from the current template and drops this edit",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_block_matches_python() {
        let text = "before\n<!-- crafty:begin — refreshed by /crafty -->\ninside\n<!-- crafty:end -->\nafter\n";
        assert_eq!(managed_block(text).as_deref(), Some("inside"));
        assert_eq!(managed_block("no markers"), None);
        assert_eq!(managed_block("<!-- crafty:begin -->\nno end"), None);
    }

    #[test]
    fn sha256_text_matches_hashlib() {
        assert_eq!(
            sha256_text("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn state_artifacts_include_codeowners() {
        let root = std::env::temp_dir().join(format!(
            "crafty-state-codeowners-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(root.join(".github/workflows")).expect("create github dir");
        std::fs::create_dir_all(root.join(".gitea")).expect("create gitea dir");
        std::fs::write(root.join("AGENTS.md"), "# agents\n").expect("write AGENTS.md");
        std::fs::write(root.join(".github/CODEOWNERS"), "* @owner\n").expect("write github");
        std::fs::write(root.join(".gitea/CODEOWNERS"), "* @owner\n").expect("write gitea");
        std::fs::write(root.join(".github/labels.md"), "# labels\n").expect("write labels");
        std::fs::write(root.join(".github/workflows/ci.yml"), "jobs: {}\n").expect("write ci");
        let state = state_write(&root, None, None, Some("1.0.0")).expect("state write");
        let artifacts = state
            .get("artifacts")
            .and_then(|value| value.as_object())
            .expect("artifacts recorded");
        assert!(
            artifacts.contains_key(".github/CODEOWNERS"),
            "{artifacts:?}"
        );
        assert!(artifacts.contains_key(".gitea/CODEOWNERS"), "{artifacts:?}");
        assert!(
            !artifacts.contains_key(".github/labels.md"),
            "{artifacts:?}"
        );
        std::fs::write(root.join(".github/CODEOWNERS"), "* @owner\n# local edit\n")
            .expect("edit CODEOWNERS");
        let config = read_text(&root.join(".crafty.json")).expect("config written");
        let cfg: Value = serde_json::from_str(&config).expect("config is JSON");
        let report = state_check(&root, Some(&cfg), None, false);
        assert!(
            report
                .warnings
                .iter()
                .any(|problem| problem.path == ".github/CODEOWNERS"
                    && problem.message.contains("modified since crafty wrote it")),
            "{:?}",
            report.warnings
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn state_write_surfaces_config_write_failures() {
        let root = std::env::temp_dir().join(format!(
            "crafty-state-write-failure-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(root.join(".crafty.json")).expect("block config path with a dir");
        let error = state_write(&root, None, None, None).expect_err("a blocked write must fail");
        assert!(error.contains("Errno 21"), "{error}");
        assert!(error.contains(".crafty.json"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
