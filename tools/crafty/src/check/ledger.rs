//! JUnit report reconciliation for `crafty check` (`check ledger --report JUNIT.xml`).
//!
//! The XML reader is a small scanner for the `<testcase>/<failure>/<error>/<skipped>` shapes a
//! JUnit report uses (the crate has no XML dependency). Valid reports have the same failed/passed
//! semantics as Python's `xml.etree.ElementTree`; a missing/unreadable report produces the same
//! `[Errno N] …` message. Malformed-XML wording is the documented fallback (`malformed XML`).

use std::path::Path;

use serde_json::Value;

use crate::pyjson::python_os_error;

use crate::check::text::{path_string, read_text, truthy};
use crate::check::Report;

/// Python `_parse_junit(path)` → the failed/passed/skipped identifiers, or the exception text
/// Python would print inside `cannot parse the JUnit report: {error}`.
#[derive(Debug, Default)]
struct JunitIds {
    failed: Vec<String>,
    passed: Vec<String>,
    skipped: Vec<String>,
}

fn parse_junit(path: &Path) -> Result<JunitIds, String> {
    let bytes = std::fs::read(path).map_err(|error| python_os_error(&error, &path_string(path)))?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if text.trim_matches(crate::pyjson::python_isspace).is_empty() {
        return Err("no element found: line 1, column 0".to_string());
    }
    let mut ids = JunitIds::default();
    let mut cursor = 0;
    while let Some(offset) = text[cursor..].find("<testcase") {
        let start = cursor + offset;
        let Some(open_end) = text[start..].find('>') else {
            return Err("malformed XML".to_string());
        };
        let header = &text[start + "<testcase".len()..start + open_end];
        let name = attribute(header, "name").unwrap_or_default();
        let classname = attribute(header, "classname").unwrap_or_default();
        let identifier = if classname.is_empty() {
            name
        } else {
            format!("{classname}.{name}")
        };
        let self_closing = header.trim_end().ends_with('/');
        if self_closing {
            ids.passed.push(identifier);
            cursor = start + open_end + 1;
            continue;
        }
        let body_start = start + open_end + 1;
        let Some(close_offset) = text[body_start..].find("</testcase>") else {
            return Err("malformed XML".to_string());
        };
        let body = &text[body_start..body_start + close_offset];
        let has_failure = body.contains("<failure") || body.contains("<error");
        let has_skipped = body.contains("<skipped");
        if has_failure {
            ids.failed.push(identifier);
        } else if has_skipped {
            ids.skipped.push(identifier);
        } else {
            ids.passed.push(identifier);
        }
        cursor = body_start + close_offset + "</testcase>".len();
    }
    Ok(ids)
}

fn attribute(header: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=");
    let mut search = 0;
    while let Some(offset) = header[search..].find(&needle) {
        let absolute = search + offset;
        let before_ok = absolute == 0 || header.as_bytes()[absolute - 1].is_ascii_whitespace();
        if !before_ok {
            search = absolute + 1;
            continue;
        }
        let mut cursor = absolute + needle.len();
        let quote = header[cursor..].chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        cursor += quote.len_utf8();
        let start = cursor;
        while let Some(character) = header[cursor..].chars().next() {
            if character == quote {
                return Some(header[start..cursor].to_string());
            }
            cursor += character.len_utf8();
        }
        return None;
    }
    None
}

/// Python `_ledger_ids(path)`.
fn ledger_ids(path: &Path) -> Vec<String> {
    let text = read_text(path).unwrap_or_default();
    let mut ids = Vec::new();
    for raw in crate::check::text::python_splitlines(&text) {
        let line = crate::check::text::py_strip(raw);
        if !line.is_empty() && !line.starts_with('#') {
            if let Some(id) = line.split_whitespace().next() {
                ids.push(id.to_string());
            }
        }
    }
    ids
}

/// Python `matches(ledger_id, candidates)`.
fn matches(ledger_id: &str, candidates: &[String]) -> bool {
    candidates.iter().any(|item| {
        item == ledger_id
            || item.ends_with(&format!(".{ledger_id}"))
            || item.ends_with(&format!("::{ledger_id}"))
    })
}

/// Python `ledger_check(root, cfg, report_path)`.
pub(crate) fn ledger_check(root: &Path, cfg: Option<&Value>, report_path: &Path) -> Report {
    let mut report = Report::new();
    let Some(ledgers) = cfg
        .and_then(|value| value.as_object())
        .and_then(|object| object.get("ledgers"))
        .and_then(|value| value.as_object())
    else {
        report.error(
            ".crafty.json",
            "no `ledgers` block: record known_failing/quarantined paths first",
        );
        return report;
    };
    let strip_path = |value: Option<&Value>| -> String {
        value
            .filter(|value| truthy(value))
            .map(|value| crate::check::text::py_strip(&crate::pyjson::py_str(value)).to_string())
            .unwrap_or_default()
    };
    let known_rel = strip_path(ledgers.get("known_failing"));
    let quarantined_rel = strip_path(ledgers.get("quarantined"));
    let known = if known_rel.is_empty() {
        Vec::new()
    } else {
        ledger_ids(&root.join(&known_rel))
    };
    let quarantined = if quarantined_rel.is_empty() {
        Vec::new()
    } else {
        ledger_ids(&root.join(&quarantined_rel))
    };
    let ids = match parse_junit(report_path) {
        Ok(ids) => ids,
        Err(message) => {
            report.error(
                path_string(report_path),
                format!("cannot parse the JUnit report: {message}"),
            );
            return report;
        }
    };
    let mut failed = ids.failed;
    let mut passed = ids.passed;
    let mut skipped = ids.skipped;
    failed.sort();
    passed.sort();
    skipped.sort();
    for test_id in &failed {
        if matches(test_id, &known) || matches(test_id, &quarantined) {
            continue;
        }
        report.error(
            test_id,
            "failure not in the known-failing ledger: fix it, or add `<id> <reason>` (and name who removes it)",
        );
    }
    for ledger_id in &known {
        if matches(ledger_id, &passed) && !matches(ledger_id, &failed) {
            report.error(
                ledger_id,
                "listed as known-failing but it passes: remove its line in this change (a fix landed)",
            );
        }
    }
    for ledger_id in &quarantined {
        if matches(ledger_id, &failed) {
            report.warn(ledger_id, "quarantined failure: reported, not gating");
        } else if !matches(ledger_id, &passed) && !matches(ledger_id, &skipped) {
            report.warn(
                ledger_id,
                "quarantine names a test the report does not contain: remove the line",
            );
        }
    }
    for ledger_id in &known {
        if !matches(ledger_id, &passed)
            && !matches(ledger_id, &failed)
            && !matches(ledger_id, &skipped)
        {
            report.warn(
                ledger_id,
                "known-failing entry names a test the report does not contain: remove or rename it",
            );
        }
    }
    report.info_set("failed", crate::check::json::Json::int(failed.len()));
    report.info_set("known_failing", crate::check::json::Json::int(known.len()));
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junit_parser_reads_testcases() {
        let directory = std::env::temp_dir().join(format!("crafty-ledger-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("create");
        let path = directory.join("report.xml");
        std::fs::write(
            &path,
            "<testsuite><testcase classname=\"t\" name=\"a\"><failure/></testcase>\
             <testcase classname=\"t\" name=\"b\"/>\
             <testcase name=\"c\"><skipped/></testcase></testsuite>",
        )
        .expect("write");
        let ids = parse_junit(&path).expect("parse");
        assert_eq!(ids.failed, vec!["t.a".to_string()]);
        assert_eq!(ids.passed, vec!["t.b".to_string()]);
        assert_eq!(ids.skipped, vec!["c".to_string()]);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&directory);
    }

    #[test]
    fn skipped_tests_count_as_present_for_ledgers() {
        let root = std::env::temp_dir().join(format!(
            "crafty-ledger-skipped-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(root.join("tests")).expect("create tests dir");
        std::fs::write(
            root.join("tests/KNOWN_FAILING_TESTS"),
            "demo_skip still flaky\n",
        )
        .expect("write known-failing ledger");
        std::fs::write(
            root.join("tests/QUARANTINED_TESTS"),
            "demo_quar #12 2026-12-01\n",
        )
        .expect("write quarantined ledger");
        let junit = root.join("tests/report.xml");
        std::fs::write(
            &junit,
            "<testsuite><testcase classname=\"t\" name=\"demo_skip\"><skipped/></testcase>\
             <testcase classname=\"t\" name=\"demo_quar\"><skipped/></testcase></testsuite>",
        )
        .expect("write junit");
        let cfg = serde_json::json!({
            "ledgers": {
                "known_failing": "tests/KNOWN_FAILING_TESTS",
                "quarantined": "tests/QUARANTINED_TESTS",
            },
        });
        let report = ledger_check(&root, Some(&cfg), &junit);
        assert!(
            report
                .warnings
                .iter()
                .all(|problem| !problem.message.contains("does not contain")),
            "{:?}",
            report.warnings
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn matches_uses_python_suffix_rules() {
        let candidates = vec!["t.demo".to_string(), "s::case".to_string()];
        assert!(matches("demo", &candidates));
        assert!(matches("case", &candidates));
        assert!(!matches("other", &candidates));
    }
}
