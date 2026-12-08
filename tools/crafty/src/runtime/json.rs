//! Python-compatible JSON rendering for `crafty runtime`.
//!
//! The Python tools print their validated result with `json.dump(result, sys.stdout,
//! ensure_ascii=False, indent=2)`: two-space indentation, `": "` after keys, one array element per
//! line and `ensure_ascii=False` string quoting. The external-command request is passed to the
//! runtime on stdin and in `CRAFTY_REQUEST_JSON` with `json.dumps(request, ensure_ascii=False)`
//! (compact separators `", "` / `": "`, insertion order), so the wrapper hand-renders it.
//!
//! ## Known divergence
//!
//! `serde_json` stores objects in a sorted map (the crate does not enable `preserve_order`), so the
//! pretty result prints object keys alphabetically while Python keeps the agent's insertion order;
//! the differential harness compares the result JSON semantically and documents this. Number
//! spelling follows `serde_json` (`1e20` vs Python's `1e+20` for exotic floats).

use serde_json::Value;

use crate::pyjson::quote;

/// `json.dump(value, ensure_ascii=False, indent=2)` without the trailing newline.
pub(crate) fn pretty(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, 0);
    out
}

fn indentation(level: usize) -> String {
    " ".repeat(level)
}

fn write_value(out: &mut String, value: &Value, level: usize) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => out.push_str(&quote(text)),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&indentation(level + 2));
                write_value(out, item, level + 2);
            }
            out.push('\n');
            out.push_str(&indentation(level));
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&indentation(level + 2));
                out.push_str(&quote(key));
                out.push_str(": ");
                write_value(out, item, level + 2);
            }
            out.push('\n');
            out.push_str(&indentation(level));
            out.push('}');
        }
    }
}

/// One wrapper request, rendered in the Python dict's insertion order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub role: String,
    pub phase: Option<String>,
    pub target: String,
    pub plan_file: String,
    pub workspace: String,
    pub plan: Option<String>,
}

impl Request {
    /// `json.dumps(request, ensure_ascii=False)` — the stdin payload and `CRAFTY_REQUEST_JSON`.
    pub(crate) fn compact_json(&self) -> String {
        let phase = match &self.phase {
            Some(phase) => quote(phase),
            None => "null".to_string(),
        };
        let mut out = format!(
            "{{\"role\": {}, \"phase\": {}, \"target\": {}, \"plan_file\": {}, \"workspace\": {}",
            quote(&self.role),
            phase,
            quote(&self.target),
            quote(&self.plan_file),
            quote(&self.workspace)
        );
        if let Some(plan) = &self.plan {
            out.push_str(", \"plan\": ");
            out.push_str(&quote(plan));
        }
        out.push('}');
        out
    }

    /// `str(request["role"])`, `str(request.get("phase") or "")`, ... for the child environment.
    pub(crate) fn environment(&self) -> Vec<(String, String)> {
        vec![
            ("CRAFTY_ROLE".to_string(), self.role.clone()),
            (
                "CRAFTY_PHASE".to_string(),
                self.phase.clone().unwrap_or_default(),
            ),
            ("CRAFTY_TARGET".to_string(), self.target.clone()),
            ("CRAFTY_PLAN_FILE".to_string(), self.plan_file.clone()),
            ("CRAFTY_REQUEST_JSON".to_string(), self.compact_json()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty_matches_python_indent_two() {
        let value = serde_json::json!({
            "status": "pass",
            "summary": "done",
            "evidence": ["cargo test", "review"],
            "findings": [],
            "extra": {"a": 1, "b": [true, null]},
        });
        assert_eq!(
            pretty(&value),
            "{\n  \"evidence\": [\n    \"cargo test\",\n    \"review\"\n  ],\n  \"extra\": {\n    \"a\": 1,\n    \"b\": [\n      true,\n      null\n    ]\n  },\n  \"findings\": [],\n  \"status\": \"pass\",\n  \"summary\": \"done\"\n}"
        );
        assert_eq!(pretty(&serde_json::json!({})), "{}");
        assert_eq!(pretty(&serde_json::json!([])), "[]");
        assert_eq!(pretty(&serde_json::json!("中文")), "\"中文\"");
    }

    #[test]
    fn request_json_preserves_python_insertion_order() {
        let request = Request {
            role: "reviewer".to_string(),
            phase: Some("plan".to_string()),
            target: "owner/repo#12".to_string(),
            plan_file: "plan.txt".to_string(),
            workspace: "/tmp/repo".to_string(),
            plan: Some("## Plan\n".to_string()),
        };
        assert_eq!(
            request.compact_json(),
            "{\"role\": \"reviewer\", \"phase\": \"plan\", \"target\": \"owner/repo#12\", \"plan_file\": \"plan.txt\", \"workspace\": \"/tmp/repo\", \"plan\": \"## Plan\\n\"}"
        );
        let no_phase = Request {
            phase: None,
            plan: None,
            ..request
        };
        assert!(no_phase.compact_json().contains("\"phase\": null"));
        assert!(!no_phase.compact_json().contains("plan\":"));
        assert_eq!(
            no_phase.environment()[1],
            ("CRAFTY_PHASE".to_string(), String::new())
        );
    }
}
