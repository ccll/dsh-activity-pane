//! In-place `.crafty.json` edit for `workflow.provisioned` (`host_provision.py::record_provisioned`).
//!
//! The Python baseline parses the config, sets the flag and re-dumps the whole file with
//! `json.dumps(config, ensure_ascii=False, indent=2) + "\n"`. That normalises the owner's
//! formatting and reorders nothing (Python dicts keep insertion order), but it rewrites every byte.
//! The Rust port has no ordered map (the ADR froze `serde_json` without `preserve_order`), so it
//! edits the flag textually instead: parse enough JSON to locate the top-level `workflow` object and
//! its `provisioned` member, then insert/replace just that token, preserving the rest of the file
//! byte for byte. A hand-edited `.crafty.json` keeps its formatting; the recorded document is
//! semantically identical to the Python dump (the differential harness compares parsed JSON).
//!
//! The scanner is deliberately small: it understands strings/escapes, objects, arrays, literals and
//! numbers, and only walks values — it never needs key ordering. `serde_json` already validated the
//! whole document before this edit runs (the caller loads it first), so a parse failure here is a
//! programming error reported as a blocking condition, not a crash.

/// The edit outcome: the flag was already `true`, or the document changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Edit {
    AlreadyTrue,
    Changed(String),
}

struct Member {
    key: String,
    value_start: usize,
    value_end: usize,
}

fn skip_whitespace(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() && matches!(bytes[index], b' ' | b'\t' | b'\n' | b'\r') {
        index += 1;
    }
    index
}

fn parse_string(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut index = start + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => return Some(index + 1),
            other if other < 0x20 => return None,
            _ => index += 1,
        }
    }
    None
}

fn parse_literal(bytes: &[u8], start: usize) -> Option<usize> {
    for literal in [b"true".as_slice(), b"false".as_slice(), b"null".as_slice()] {
        if bytes[start..].starts_with(literal) {
            return Some(start + literal.len());
        }
    }
    let mut index = start;
    while index < bytes.len()
        && matches!(bytes[index], b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
    {
        index += 1;
    }
    (index > start).then_some(index)
}

fn parse_value(bytes: &[u8], start: usize) -> Option<usize> {
    let start = skip_whitespace(bytes, start);
    match bytes.get(start)? {
        b'{' => parse_object(bytes, start).map(|(end, _)| end),
        b'[' => parse_array(bytes, start).map(|(end, _)| end),
        b'"' => parse_string(bytes, start),
        _ => parse_literal(bytes, start),
    }
}

fn parse_object(bytes: &[u8], start: usize) -> Option<(usize, Vec<Member>)> {
    let mut members = Vec::new();
    let mut index = skip_whitespace(bytes, start + 1);
    if bytes.get(index) == Some(&b'}') {
        return Some((index + 1, members));
    }
    loop {
        index = skip_whitespace(bytes, index);
        let key_end = parse_string(bytes, index)?;
        let key = String::from_utf8_lossy(&bytes[index + 1..key_end - 1]).to_string();
        index = skip_whitespace(bytes, key_end);
        if bytes.get(index) != Some(&b':') {
            return None;
        }
        let value_start = skip_whitespace(bytes, index + 1);
        let value_end = parse_value(bytes, value_start)?;
        members.push(Member {
            key,
            value_start,
            value_end,
        });
        index = skip_whitespace(bytes, value_end);
        match bytes.get(index) {
            Some(b',') => index += 1,
            Some(b'}') => return Some((index + 1, members)),
            _ => return None,
        }
    }
}

fn parse_array(bytes: &[u8], start: usize) -> Option<(usize, Vec<usize>)> {
    let mut values = Vec::new();
    let mut index = skip_whitespace(bytes, start + 1);
    if bytes.get(index) == Some(&b']') {
        return Some((index + 1, values));
    }
    loop {
        let value_end = parse_value(bytes, index)?;
        values.push(value_end);
        index = skip_whitespace(bytes, value_end);
        match bytes.get(index) {
            Some(b',') => index += 1,
            Some(b']') => return Some((index + 1, values)),
            _ => return None,
        }
    }
}

fn top_object(bytes: &[u8]) -> Option<(usize, Vec<Member>)> {
    let start = skip_whitespace(bytes, 0);
    if bytes.get(start) != Some(&b'{') {
        return None;
    }
    parse_object(bytes, start)
}

fn closing_brace(bytes: &[u8], object_start: usize) -> Option<usize> {
    let (end, _) = parse_object(bytes, object_start)?;
    Some(end - 1)
}

fn find_member<'a>(members: &'a [Member], key: &str) -> Option<&'a Member> {
    members.iter().find(|member| member.key == key)
}

/// Insert `provisioned: true` (or the whole `workflow` object) into the document text.
fn changed(text: &str, edits: Vec<(usize, usize, String)>) -> String {
    let mut out = text.to_string();
    for (start, end, replacement) in edits.into_iter().rev() {
        out.replace_range(start..end, &replacement);
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Set `workflow.provisioned = true` textually; `Err` is a blocking (exit 1) condition.
pub(crate) fn set_provisioned(text: &str) -> Result<Edit, String> {
    let bytes = text.as_bytes();
    let Some((_, members)) = top_object(bytes) else {
        return Err(
            "cannot record workflow.provisioned: .crafty.json is not a JSON object".to_string(),
        );
    };
    match find_member(&members, "workflow") {
        None => {
            let top_close = top_object(bytes)
                .map(|(end, _)| end - 1)
                .ok_or_else(|| "cannot record workflow.provisioned: malformed JSON".to_string())?;
            let empty = members.is_empty();
            let insertion = if empty {
                "\"workflow\": {\"provisioned\": true}".to_string()
            } else {
                ",\n  \"workflow\": {\"provisioned\": true}\n".to_string()
            };
            Ok(Edit::Changed(changed(
                text,
                vec![(top_close, top_close, insertion)],
            )))
        }
        Some(workflow) => {
            if bytes.get(workflow.value_start) != Some(&b'{') {
                return Err(
                    "cannot record workflow.provisioned: .crafty.json workflow is not an object"
                        .to_string(),
                );
            }
            let (_, workflow_members) = parse_object(bytes, workflow.value_start)
                .ok_or_else(|| "cannot record workflow.provisioned: malformed JSON".to_string())?;
            match find_member(&workflow_members, "provisioned") {
                Some(member) => {
                    let raw = &text[member.value_start..member.value_end];
                    if serde_json::from_str::<serde_json::Value>(raw).ok()
                        == Some(serde_json::Value::Bool(true))
                    {
                        return Ok(Edit::AlreadyTrue);
                    }
                    Ok(Edit::Changed(changed(
                        text,
                        vec![(member.value_start, member.value_end, "true".to_string())],
                    )))
                }
                None => {
                    let close = closing_brace(bytes, workflow.value_start).ok_or_else(|| {
                        "cannot record workflow.provisioned: malformed JSON".to_string()
                    })?;
                    let insertion = if workflow_members.is_empty() {
                        "\"provisioned\": true".to_string()
                    } else {
                        ", \"provisioned\": true".to_string()
                    };
                    Ok(Edit::Changed(changed(
                        text,
                        vec![(close, close, insertion)],
                    )))
                }
            }
        }
    }
}

/// Append objects to `upgrades.decisions` textually (append-only history, owner formatting kept).
/// `entries` must be non-empty; an empty slice is reported as [`Edit::AlreadyTrue`] so callers can
/// treat it as "nothing to record". A malformed document or a non-object `upgrades`/non-array
/// `decisions` is a blocking (exit 1) condition.
pub(crate) fn append_upgrade_decisions(
    text: &str,
    entries: &[serde_json::Value],
) -> Result<Edit, String> {
    if entries.is_empty() {
        return Ok(Edit::AlreadyTrue);
    }
    let bytes = text.as_bytes();
    let Some((top_end, members)) = top_object(bytes) else {
        return Err(
            "cannot record upgrades.decisions: .crafty.json is not a JSON object".to_string(),
        );
    };
    let rendered: Vec<String> = entries
        .iter()
        .map(|entry| serde_json::to_string(entry).unwrap_or_else(|_| "null".to_string()))
        .collect();
    let joined = rendered.join(", ");
    match find_member(&members, "upgrades") {
        None => {
            let close = top_end - 1;
            let insertion = if members.is_empty() {
                format!("\"upgrades\": {{\"decisions\": [{joined}]}}")
            } else {
                format!(",\n  \"upgrades\": {{\n    \"decisions\": [{joined}]\n  }}\n")
            };
            Ok(Edit::Changed(changed(
                text,
                vec![(close, close, insertion)],
            )))
        }
        Some(upgrades) => {
            if bytes.get(upgrades.value_start) != Some(&b'{') {
                return Err(
                    "cannot record upgrades.decisions: .crafty.json upgrades is not an object"
                        .to_string(),
                );
            }
            let (_, upgrade_members) = parse_object(bytes, upgrades.value_start)
                .ok_or_else(|| "cannot record upgrades.decisions: malformed JSON".to_string())?;
            match find_member(&upgrade_members, "decisions") {
                None => {
                    let close = closing_brace(bytes, upgrades.value_start).ok_or_else(|| {
                        "cannot record upgrades.decisions: malformed JSON".to_string()
                    })?;
                    let insertion = if upgrade_members.is_empty() {
                        format!("\"decisions\": [{joined}]")
                    } else {
                        format!(", \"decisions\": [{joined}]")
                    };
                    Ok(Edit::Changed(changed(
                        text,
                        vec![(close, close, insertion)],
                    )))
                }
                Some(decisions) => {
                    let raw = &text[decisions.value_start..decisions.value_end];
                    if !raw.trim_start().starts_with('[') {
                        return Err(
                            "cannot record upgrades.decisions: .crafty.json upgrades.decisions is not an array"
                                .to_string(),
                        );
                    }
                    let close = decisions.value_end.saturating_sub(1);
                    // The array may be empty with any whitespace (`[]`, `[ ]`, `[\n]`); an empty
                    // inner value takes no leading comma, an existing value does.
                    let inner = &text[decisions.value_start + 1..close];
                    let insertion = if inner.trim().is_empty() {
                        joined
                    } else {
                        format!(", {joined}")
                    };
                    Ok(Edit::Changed(changed(
                        text,
                        vec![(close, close, insertion)],
                    )))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> serde_json::Value {
        serde_json::from_str(text).expect("valid JSON after the edit")
    }

    #[test]
    fn replaces_an_existing_false_value_in_place() {
        let text = "{\n  \"slug\": \"demo\",\n  \"workflow\": {\n    \"enabled\": true,\n    \"provisioned\": false\n  }\n}\n";
        let Edit::Changed(updated) = set_provisioned(text).expect("edit") else {
            panic!("expected a change");
        };
        assert_eq!(parsed(&updated)["workflow"]["provisioned"], true);
        assert_eq!(parsed(&updated)["slug"], "demo");
        assert!(updated.contains("\"slug\": \"demo\""));
        assert!(updated.ends_with('\n'));
    }

    #[test]
    fn already_true_is_unchanged() {
        let text = "{\n  \"workflow\": {\n    \"provisioned\": true\n  }\n}\n";
        assert_eq!(set_provisioned(text).expect("edit"), Edit::AlreadyTrue);
    }

    #[test]
    fn appends_the_flag_to_an_existing_workflow_object() {
        let text = "{\"workflow\": {\"enabled\": true}}";
        let Edit::Changed(updated) = set_provisioned(text).expect("edit") else {
            panic!("expected a change");
        };
        assert_eq!(parsed(&updated)["workflow"]["provisioned"], true);
        assert_eq!(parsed(&updated)["workflow"]["enabled"], true);
    }

    #[test]
    fn appends_a_workflow_object_when_missing() {
        let text = "{\n  \"slug\": \"demo\"\n}\n";
        let updated = match set_provisioned(text).expect("edit") {
            Edit::Changed(updated) => updated,
            Edit::AlreadyTrue => panic!("expected a change"),
        };
        assert_eq!(parsed(&updated)["workflow"]["provisioned"], true);
        assert_eq!(parsed(&updated)["slug"], "demo");

        let empty = "{}";
        let Edit::Changed(updated) = set_provisioned(empty).expect("edit") else {
            panic!("expected a change");
        };
        assert_eq!(parsed(&updated)["workflow"]["provisioned"], true);
    }

    #[test]
    fn non_object_workflow_is_blocking() {
        let text = "{\"workflow\": []}";
        assert_eq!(
            set_provisioned(text).unwrap_err(),
            "cannot record workflow.provisioned: .crafty.json workflow is not an object"
        );
        assert_eq!(
            set_provisioned("[]").unwrap_err(),
            "cannot record workflow.provisioned: .crafty.json is not a JSON object"
        );
    }

    #[test]
    fn strings_containing_workflow_do_not_confuse_the_scanner() {
        let text = "{\n  \"_note\": \"the workflow.provisioned flag\",\n  \"workflow\": {\n    \"enabled\": true\n  }\n}\n";
        let updated = match set_provisioned(text).expect("edit") {
            Edit::Changed(updated) => updated,
            Edit::AlreadyTrue => panic!("expected a change"),
        };
        assert_eq!(parsed(&updated)["workflow"]["provisioned"], true);
        assert_eq!(parsed(&updated)["_note"], "the workflow.provisioned flag");
    }
}

#[cfg(test)]
mod decision_tests {
    use super::*;

    fn parsed(text: &str) -> serde_json::Value {
        serde_json::from_str(text).expect("valid JSON after the edit")
    }

    fn entries() -> Vec<serde_json::Value> {
        vec![serde_json::json!({
            "date": "2026-12-07",
            "item": "labels: in progress",
            "choice": "sync",
            "detail": "mapped and archived",
            "revisit": "never"
        })]
    }

    #[test]
    fn appends_into_an_existing_decisions_array() {
        let text = "{\n  \"upgrades\": {\n    \"decisions\": [\n      {\"item\": \"old\"}\n    ]\n  }\n}\n";
        let Edit::Changed(updated) = append_upgrade_decisions(text, &entries()).expect("edit")
        else {
            panic!("expected a change");
        };
        let value = parsed(&updated);
        let decisions = value["upgrades"]["decisions"].as_array().expect("array");
        assert_eq!(decisions.len(), 2);
        assert_eq!(decisions[0]["item"], "old");
        assert_eq!(decisions[1]["item"], "labels: in progress");
        assert!(updated.contains("\"item\": \"old\""));
    }

    #[test]
    fn creates_decisions_when_upgrades_exists_without_the_key() {
        let text = "{\"upgrades\": {\"decisions\": []}}";
        let Edit::Changed(updated) = append_upgrade_decisions(text, &entries()).expect("edit")
        else {
            panic!("expected a change");
        };
        assert_eq!(
            parsed(&updated)["upgrades"]["decisions"]
                .as_array()
                .expect("array")
                .len(),
            1
        );
    }

    #[test]
    fn creates_upgrades_when_missing() {
        let text = "{\n  \"slug\": \"demo\"\n}\n";
        let Edit::Changed(updated) = append_upgrade_decisions(text, &entries()).expect("edit")
        else {
            panic!("expected a change");
        };
        assert_eq!(parsed(&updated)["slug"], "demo");
        assert_eq!(
            parsed(&updated)["upgrades"]["decisions"]
                .as_array()
                .expect("array")
                .len(),
            1
        );
    }

    #[test]
    fn whitespace_only_decisions_arrays_stay_valid_json() {
        for text in [
            "{\"upgrades\": {\"decisions\": [ ]}}",
            "{\"upgrades\": {\"decisions\": [\n  ]}}",
        ] {
            let Edit::Changed(updated) = append_upgrade_decisions(text, &entries()).expect("edit")
            else {
                panic!("expected a change");
            };
            let parsed = parsed(&updated);
            assert_eq!(
                parsed["upgrades"]["decisions"]
                    .as_array()
                    .expect("array")
                    .len(),
                1
            );
        }
    }

    #[test]
    fn empty_entries_are_a_noop_and_bad_shapes_are_blocking() {
        assert_eq!(
            append_upgrade_decisions("{}", &[]).expect("noop"),
            Edit::AlreadyTrue
        );
        assert!(append_upgrade_decisions("{\"upgrades\": []}", &entries()).is_err());
        assert!(
            append_upgrade_decisions("{\"upgrades\": {\"decisions\": {}}}", &entries()).is_err()
        );
    }
}
