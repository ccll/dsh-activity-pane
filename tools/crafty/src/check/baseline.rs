//! Baseline replay/write helpers for `crafty check --baseline` / `--write-baseline`.
//!
//! Byte-compatible with Python's `load_baseline`/`apply_baseline`/`write_baseline`, including the
//! checkout-relative `path<TAB>message` keys that keep a baseline portable.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use crate::check::text::{is_absolute, path_string, read_text, relative_path};
use crate::check::{json, Problem, Report};

/// Python `baseline_key(problem, root)`.
pub(crate) fn baseline_key(problem: &Problem, root: Option<&Path>) -> String {
    let mut path = problem.path.clone();
    if let Some(root) = root {
        if is_absolute(&path) {
            path = relative_path(&path, &path_string(root));
        }
    }
    format!("{}\t{}", path, problem.message)
}

/// Python `load_baseline(path)`.
pub(crate) fn load_baseline(path: &Path) -> (BTreeSet<String>, BTreeSet<String>) {
    let empty = (BTreeSet::new(), BTreeSet::new());
    let Some(data) = read_text(path) else {
        return empty;
    };
    if data.is_empty() {
        return empty;
    }
    let Ok(parsed) = serde_json::from_str::<Value>(&data) else {
        return empty;
    };
    let strings = |value: Option<&Value>| -> BTreeSet<String> {
        match value {
            Some(Value::Array(items)) => items.iter().map(crate::pyjson::py_str).collect(),
            _ => BTreeSet::new(),
        }
    };
    match &parsed {
        Value::Object(object) => (
            strings(object.get("errors")),
            strings(object.get("warnings")),
        ),
        Value::Array(items) => (
            items.iter().map(crate::pyjson::py_str).collect(),
            BTreeSet::new(),
        ),
        _ => empty,
    }
}

/// Python `apply_baseline(report, baseline, root=None)`.
pub(crate) fn apply_baseline(
    report: &mut Report,
    errors: BTreeSet<String>,
    warnings: BTreeSet<String>,
    root: Option<&Path>,
) {
    if !errors.is_empty() {
        let mut suppressed = 0usize;
        report.errors.retain(|problem| {
            if errors.contains(&baseline_key(problem, root)) {
                suppressed += 1;
                false
            } else {
                true
            }
        });
        report.info_set("baseline_suppressed_errors", json::Json::int(suppressed));
    }
    if !warnings.is_empty() {
        let mut suppressed = 0usize;
        report.warnings.retain(|problem| {
            if warnings.contains(&baseline_key(problem, root)) {
                suppressed += 1;
                false
            } else {
                true
            }
        });
        report.info_set("baseline_suppressed_warnings", json::Json::int(suppressed));
    }
}

/// Python `write_baseline(report, path, root=None)`: write the baseline, surfacing filesystem
/// errors (with the path) so `--write-baseline` cannot print success after a failed write.
pub(crate) fn write_baseline(
    report: &Report,
    path: &Path,
    root: Option<&Path>,
) -> Result<(), String> {
    let mut errors: Vec<String> = report
        .errors
        .iter()
        .map(|problem| baseline_key(problem, root))
        .collect();
    errors.sort();
    let mut warnings: Vec<String> = report
        .warnings
        .iter()
        .map(|problem| baseline_key(problem, root))
        .collect();
    warnings.sort();
    let payload = json::Json::Object(vec![
        ("errors".to_string(), json::Json::strings(&errors)),
        ("warnings".to_string(), json::Json::strings(&warnings)),
    ]);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|error| crate::pyjson::python_os_error(&error, &path_string(parent)))?;
        }
    }
    std::fs::write(path, format!("{}\n", json::pretty_dumps(&payload)))
        .map_err(|error| crate::pyjson::python_os_error(&error, &path_string(path)))
}

/// Python `apply_baseline(replay, load_baseline(target), root)` convenience for writers.
pub(crate) fn replay(report: &mut Report, path: &Path, root: Option<&Path>) {
    let (errors, warnings) = load_baseline(path);
    apply_baseline(report, errors, warnings, root);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseline_keys_are_portable_across_checkouts() {
        let root = Path::new("/tmp/repo");
        let problem = Problem {
            path: "/tmp/repo/AGENTS.md".to_string(),
            message: "known break".to_string(),
        };
        assert_eq!(baseline_key(&problem, Some(root)), "AGENTS.md\tknown break");
        let relative = Problem {
            path: "AGENTS.md".to_string(),
            message: "known break".to_string(),
        };
        assert_eq!(
            baseline_key(&relative, Some(root)),
            "AGENTS.md\tknown break"
        );
    }

    #[test]
    fn write_failures_surface_the_os_error() {
        let root = std::env::temp_dir().join(format!(
            "crafty-baseline-write-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).expect("create workspace");
        let written = root.join("nested/baseline.json");
        write_baseline(&Report::new(), &written, Some(&root)).expect("write baseline");
        assert!(written.is_file());
        std::fs::write(root.join(".crafty"), "not a directory").expect("blocker file");
        let blocked = root.join(".crafty/baseline.json");
        let error = write_baseline(&Report::new(), &blocked, Some(&root))
            .expect_err("a blocked write must be an error");
        assert!(error.contains("Errno 17"), "{error}");
        assert!(error.contains(".crafty"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
