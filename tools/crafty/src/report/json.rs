//! Python-compatible JSON/string helpers for `crafty report`.
//!
//! The generic Python-compatibility layer (string quoting, `repr`, JSONDecodeError/OSError
//! phrasing) lives in [`crate::pyjson`] because `workflow` needs the same facts; this module
//! re-exports it for the existing report imports and adds the host-payload renderers that are
//! specific to `agent_report.py`.

pub use crate::pyjson::{
    pretty_string_array, py_list, py_str_repr, py_tuple, python_isspace, python_json_error,
    python_os_error, python_strip, quote, quote_opt, shlex_quote,
};

/// `{"labels": [...]}` as Python `json.dumps({"labels": labels}, ensure_ascii=False)` prints it
/// (default separators `", "` / `": "`), used for the `tea api` label payload.
pub fn compact_labels_payload(labels: &[String]) -> String {
    let mut out = String::from("{\"labels\": [");
    for (index, label) in labels.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&quote(label));
    }
    out.push_str("]}");
    out
}

/// `{"event": event, "body": body}` in Python dict insertion order.
pub fn compact_review_payload(event: &str, body: &str) -> String {
    format!("{{\"event\": {}, \"body\": {}}}", quote(event), quote(body))
}

/// `{"body": body}` in Python insertion order.
pub fn compact_body_payload(body: &str) -> String {
    format!("{{\"body\": {}}}", quote(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_payloads_match_python() {
        assert_eq!(
            compact_labels_payload(&["stage:ready".to_string()]),
            "{\"labels\": [\"stage:ready\"]}"
        );
        assert_eq!(
            compact_labels_payload(&["a".to_string(), "b".to_string()]),
            "{\"labels\": [\"a\", \"b\"]}"
        );
        assert_eq!(
            compact_review_payload("APPROVED", "ok"),
            "{\"event\": \"APPROVED\", \"body\": \"ok\"}"
        );
        assert_eq!(compact_body_payload("ok"), "{\"body\": \"ok\"}");
    }
}
