//! Python-compatible JSON rendering for `crafty check`.
//!
//! The Python checker prints `--json` output with `json.dumps(..., ensure_ascii=False, indent=2)`
//! and prints its info line with plain `str()` of the recorded values. serde_json's default
//! `Value` map sorts object keys (Python dicts keep insertion order), so the report builds its own
//! ordered [`Json`] tree here and this module renders it exactly like CPython's `json` module.

use crate::pyjson::{py_str_repr, quote};

/// A JSON value that keeps object entry order, so Python dict insertion order survives.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Array(Vec<Json>),
    /// Object entries in Python dict insertion order.
    Object(Vec<(String, Json)>),
}

impl Json {
    pub(crate) fn string(text: impl Into<String>) -> Self {
        Json::String(text.into())
    }

    pub(crate) fn int(value: usize) -> Self {
        Json::Int(value as i64)
    }

    pub(crate) fn strings(items: &[String]) -> Self {
        Json::Array(items.iter().cloned().map(Json::String).collect())
    }

    /// Convert a `serde_json::Value`; object order is whatever serde parsed (sorted for the default
    /// build), which only matters for the free-form `domain` value recorded in `info`.
    pub(crate) fn from_serde(value: &serde_json::Value) -> Self {
        match value {
            serde_json::Value::Null => Json::Null,
            serde_json::Value::Bool(boolean) => Json::Bool(*boolean),
            serde_json::Value::Number(number) => {
                if let Some(integer) = number.as_i64() {
                    Json::Int(integer)
                } else if let Some(unsigned) = number.as_u64() {
                    Json::Int(unsigned as i64)
                } else {
                    Json::Float(number.as_f64().unwrap_or(0.0))
                }
            }
            serde_json::Value::String(text) => Json::String(text.clone()),
            serde_json::Value::Array(items) => {
                Json::Array(items.iter().map(Json::from_serde).collect())
            }
            serde_json::Value::Object(map) => Json::Object(
                map.iter()
                    .map(|(key, item)| (key.clone(), Json::from_serde(item)))
                    .collect(),
            ),
        }
    }

    /// Python `str(value)` for a JSON value: the spelling the info line uses.
    pub(crate) fn python_str(&self) -> String {
        match self {
            Json::Null => "None".to_string(),
            Json::Bool(true) => "True".to_string(),
            Json::Bool(false) => "False".to_string(),
            Json::Int(value) => value.to_string(),
            Json::Float(value) => python_float(*value),
            Json::String(text) => text.clone(),
            Json::Array(items) => {
                let rendered: Vec<String> = items.iter().map(Json::python_repr).collect();
                format!("[{}]", rendered.join(", "))
            }
            Json::Object(entries) => {
                let rendered: Vec<String> = entries
                    .iter()
                    .map(|(key, item)| format!("{}: {}", py_str_repr(key), item.python_repr()))
                    .collect();
                format!("{{{}}}", rendered.join(", "))
            }
        }
    }

    /// Python `repr(value)`: strings are quoted, containers delegate to `str()`.
    fn python_repr(&self) -> String {
        match self {
            Json::String(text) => py_str_repr(text),
            other => other.python_str(),
        }
    }
}

/// CPython's `float.__repr__` for the values configuration files carry.
///
/// `json.dumps` spells floats with `repr`: exponent form outside `1e-4 <= |x| < 1e16`, a trailing
/// `.0` for integral values, and a signed two-digit-minimum exponent (`1e+20`, `1e-05`).
fn python_float(value: f64) -> String {
    if !value.is_finite() {
        return if value.is_nan() {
            "NaN".to_string()
        } else if value > 0.0 {
            "Infinity".to_string()
        } else {
            "-Infinity".to_string()
        };
    }
    let magnitude = value.abs();
    if magnitude != 0.0 && !(1e-4..1e16).contains(&magnitude) {
        let rendered = format!("{value:e}");
        return normalize_exponent(&rendered);
    }
    let rendered = format!("{value:?}");
    if rendered.contains(['.', 'e', 'E']) {
        rendered
    } else {
        format!("{rendered}.0")
    }
}

/// Python spells exponents as `1e+20` / `1.5e-05`: explicit sign and at least two digits.
fn normalize_exponent(rendered: &str) -> String {
    let Some((mantissa, exponent)) = rendered.split_once('e') else {
        return rendered.to_string();
    };
    let (sign, digits) = match exponent.strip_prefix('-') {
        Some(digits) => ('-', digits),
        None => ('+', exponent.strip_prefix('+').unwrap_or(exponent)),
    };
    format!("{mantissa}e{sign}{digits:0>2}")
}

/// `json.dumps(value, ensure_ascii=False, indent=2)` exactly (no trailing newline; `print` adds it).
pub(crate) fn pretty_dumps(value: &Json) -> String {
    let mut out = String::new();
    write_value(&mut out, value, 0);
    out
}

fn write_value(out: &mut String, value: &Json, indent: usize) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Int(number) => out.push_str(&number.to_string()),
        Json::Float(number) => out.push_str(&python_float(*number)),
        Json::String(text) => out.push_str(&quote(text)),
        Json::Array(items) => {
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
                out.push_str(&" ".repeat(indent + 2));
                write_value(out, item, indent + 2);
            }
            out.push('\n');
            out.push_str(&" ".repeat(indent));
            out.push(']');
        }
        Json::Object(entries) => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (index, (key, item)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&" ".repeat(indent + 2));
                out.push_str(&quote(key));
                out.push_str(": ");
                write_value(out, item, indent + 2);
            }
            out.push('\n');
            out.push_str(&" ".repeat(indent));
            out.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty_json_matches_python_indent() {
        let value = Json::Object(vec![
            ("ok".to_string(), Json::Bool(true)),
            (
                "errors".to_string(),
                Json::Array(vec![Json::Object(vec![
                    ("path".to_string(), Json::string(".crafty.json")),
                    ("message".to_string(), Json::string("中文")),
                ])]),
            ),
            ("warnings".to_string(), Json::Array(Vec::new())),
            (
                "info".to_string(),
                Json::Object(vec![
                    ("load_sets".to_string(), Json::Int(1)),
                    ("skills".to_string(), Json::strings(&["a".to_string()])),
                ]),
            ),
        ]);
        assert_eq!(
            pretty_dumps(&value),
            "{\n  \"ok\": true,\n  \"errors\": [\n    {\n      \"path\": \".crafty.json\",\n      \"message\": \"中文\"\n    }\n  ],\n  \"warnings\": [],\n  \"info\": {\n    \"load_sets\": 1,\n    \"skills\": [\n      \"a\"\n    ]\n  }\n}"
        );
    }

    #[test]
    fn python_str_matches_python_for_report_values() {
        assert_eq!(Json::Null.python_str(), "None");
        assert_eq!(Json::Bool(true).python_str(), "True");
        assert_eq!(Json::Int(3).python_str(), "3");
        assert_eq!(Json::Float(2.0).python_str(), "2.0");
        assert_eq!(Json::Float(1e20).python_str(), "1e+20");
        assert_eq!(Json::Float(1e-5).python_str(), "1e-05");
        assert_eq!(
            Json::strings(&["demo".to_string(), "x".to_string()]).python_str(),
            "['demo', 'x']"
        );
        assert_eq!(
            Json::Object(vec![
                ("rows".to_string(), Json::Int(1)),
                ("check".to_string(), Json::Int(2)),
            ])
            .python_str(),
            "{'rows': 1, 'check': 2}"
        );
    }
}
