//! Python-compatible JSON/string helpers shared by every subcommand.
//!
//! The differential harnesses compare Rust output with the Python tools byte for byte, so the
//! serializers here reproduce `json.dumps(...)`, Python `str()`/`repr()` for the values hand-written
//! tooling passes around, `shlex.quote`, and the Python phrasing of JSON-decoding/OS errors. This is
//! deliberately not the serde default output: serde_json sorts object keys and words its errors
//! differently.

use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

/// Python `str.isspace()`: Unicode `White_Space` plus the ASCII separators U+001C–U+001F, which
/// `char::is_whitespace()` alone does not treat as whitespace.
pub fn python_isspace(character: char) -> bool {
    ('\u{1c}'..='\u{1f}').contains(&character) || character.is_whitespace()
}

/// Python `str.strip()` for the same reasoning as [`python_isspace`].
pub fn python_strip(value: &str) -> &str {
    value.trim_matches(python_isspace)
}

/// Quote a string exactly like `json.dumps(value, ensure_ascii=False)`.
pub fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if (character as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", character as u32);
            }
            character => out.push(character),
        }
    }
    out.push('"');
    out
}

/// Quote an optional string as JSON (`null` when absent).
pub fn quote_opt(value: Option<&str>) -> String {
    value.map_or_else(|| "null".to_string(), quote)
}

/// Quote a string exactly like `json.dumps(value, ensure_ascii=True)` (the default), used for the
/// payloads the host CLI receives on stdin or as `-d`.
pub fn quote_ascii(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if (' '..='~').contains(&character) => out.push(character),
            character => {
                let code = character as u32;
                if code > 0xffff {
                    // Python json.dumps emits the UTF-16 surrogate pair, lower-case hex.
                    let adjusted = code - 0x1_0000;
                    let high = 0xd800 + (adjusted >> 10);
                    let low = 0xdc00 + (adjusted & 0x3ff);
                    let _ = write!(out, "\\u{high:04x}\\u{low:04x}");
                } else {
                    let _ = write!(out, "\\u{code:04x}");
                }
            }
        }
    }
    out.push('"');
    out
}

/// Pretty-print a list of strings at the given indentation, as `json.dumps(..., indent=2)` does.
pub fn pretty_string_array(out: &mut String, items: &[String], indent: usize) {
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
        out.push_str(&quote(item));
    }
    out.push('\n');
    out.push_str(&" ".repeat(indent));
    out.push(']');
}

/// Python `shlex.quote`: leave shell-safe strings alone, otherwise single-quote and splice any
/// embedded single quote as `'"'"'`.
pub fn shlex_quote(value: &str) -> String {
    let safe = !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "@%+=:,./-_".contains(character));
    if safe {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

/// Python `repr()` for strings, used verbatim in the error messages the Python tool raises.
pub fn py_str_repr(value: &str) -> String {
    let quote_character = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(value.len() + 2);
    out.push(quote_character);
    for character in value.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if character == quote_character => {
                out.push('\\');
                out.push(character);
            }
            character if (character as u32) < 0x20 || character as u32 == 0x7f => {
                let _ = write!(out, "\\x{:02x}", character as u32);
            }
            character => out.push(character),
        }
    }
    out.push(quote_character);
    out
}

/// Python `int(value)` for JSON values: JSON integers, bools (an `int` subclass), floats truncated
/// toward zero, and strings Python's `int()` accepts. Values Python raises `TypeError`/`ValueError`
/// for become `None`.
pub fn python_int(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                return Some(integer);
            }
            if let Some(integer) = number.as_u64() {
                return i64::try_from(integer).ok();
            }
            let float = number.as_f64()?;
            if float.is_finite() && float >= i64::MIN as f64 && float <= i64::MAX as f64 {
                Some(float.trunc() as i64)
            } else {
                None
            }
        }
        Value::String(text) => crate::argparse::parse_python_int(text),
        _ => None,
    }
}

/// Python `os.path.abspath`: join against the current directory and collapse `.`/`..` lexically
/// (no symlink resolution), as `os.path.normpath(os.path.join(cwd, path))` does.
pub fn absolute_path(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Python `bool(value)` for JSON values: `None`, `False`, zero numbers, empty strings and empty
/// containers are falsy; everything else is truthy.
pub fn py_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().map(|float| float != 0.0).unwrap_or(true),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Python `str()` for the JSON scalars/containers the tools pass around.
///
/// The Python tools call `str()` on host-supplied JSON values (`required_checks`,
/// `risk.high_paths`, check states, label ids). Real configurations are strings, but the
/// conversion itself is cheap to mirror, including Python's `None`/`True` spellings and the
/// repr-style quoting inside containers.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        other => py_repr(other),
    }
}

/// Python `repr()` for JSON values (containers delegate to `str()`-style rendering, which is the
/// same as `repr()` for lists/dicts).
pub fn py_repr(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let rendered: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", rendered.join(", "))
        }
        Value::Object(map) => {
            let rendered: Vec<String> = map
                .iter()
                .map(|(key, item)| format!("{}: {}", py_str_repr(key), py_repr(item)))
                .collect();
            format!("{{{}}}", rendered.join(", "))
        }
        Value::String(text) => py_str_repr(text),
        other => py_str(other),
    }
}

/// Python tuple `repr` for a fixed table, e.g. `('low', 'medium', 'high')`.
pub fn py_tuple(items: &[&str]) -> String {
    let rendered: Vec<String> = items.iter().map(|item| py_str_repr(item)).collect();
    format!("({})", rendered.join(", "))
}

/// Python list `repr` for a list of strings, e.g. `['stage:ready']`.
pub fn py_list(items: &[String]) -> String {
    let rendered: Vec<String> = items.iter().map(|item| py_str_repr(item)).collect();
    format!("[{}]", rendered.join(", "))
}

/// Translate a serde_json decoding error into the `json.JSONDecodeError` str the Python tool
/// prints. The shapes the Python tools' tests and real callers hit are covered; anything else
/// falls back to the serde wording (see the known-divergences note in `report::mod`).
pub fn python_json_error(error: &serde_json::Error, raw: &str) -> String {
    let text = error.to_string();
    let chars: Vec<char> = raw.chars().collect();
    let line = error.line();
    let column = error.column();
    // Non-EOF serde errors point at the offending character (1-based column); EOF errors report
    // the number of characters consumed in the current line (0-based).
    let at = |offset: usize| position(&chars, offset);
    let plain = |message: &str| format!("{message}: {}", at(column.saturating_sub(1)));
    if text.starts_with("expected value") {
        return plain("Expecting value");
    }
    if text.starts_with("key must be a string") {
        return plain("Expecting property name enclosed in double quotes");
    }
    if text.starts_with("expected `:`") {
        return plain("Expecting ':' delimiter");
    }
    if text.starts_with("expected `,` or") {
        return plain("Expecting ',' delimiter");
    }
    if text.starts_with("trailing characters") {
        return plain("Extra data");
    }
    if text.starts_with("trailing comma") {
        let offset = column.saturating_sub(1);
        let closer = chars.get(offset).copied().unwrap_or('}');
        if closer == ']' {
            return format!("Expecting value: {}", at(offset));
        }
        return format!(
            "Expecting property name enclosed in double quotes: {}",
            at(offset)
        );
    }
    if text.starts_with("EOF while parsing a value") {
        return eof_value_error(&chars, eof_offset(&chars, line, column));
    }
    if text.starts_with("EOF while parsing a list") {
        let end = eof_offset(&chars, line, column);
        let message = match last_non_space(&chars, end).map(|(_, character)| character) {
            Some('[') | Some(',') => "Expecting value",
            _ => "Expecting ',' delimiter",
        };
        return format!("{message}: {}", at(end));
    }
    if text.starts_with("EOF while parsing an object") {
        let end = eof_offset(&chars, line, column);
        let message = match last_non_space(&chars, end).map(|(_, character)| character) {
            Some('{') | Some(',') => "Expecting property name enclosed in double quotes",
            Some('"') if string_is_key(&chars, end) => "Expecting ':' delimiter",
            Some('"') => "Expecting ',' delimiter",
            _ => "Expecting ',' delimiter",
        };
        return format!("{message}: {}", at(end));
    }
    if text.starts_with("EOF while parsing a string") {
        let end = eof_offset(&chars, line, column);
        let start = unterminated_string_start(&chars, end);
        return format!("Unterminated string starting at: {}", at(start));
    }
    if text.starts_with("invalid number") {
        let offset = column.saturating_sub(1);
        let message = if container_stack(&chars, offset).is_empty() {
            "Extra data"
        } else {
            "Expecting ',' delimiter"
        };
        return format!("{message}: {}", at(offset));
    }
    if text.starts_with("expected ident") {
        let offset = column.saturating_sub(1);
        let start = token_start(&chars, offset);
        return format!("Expecting value: {}", at(start));
    }
    if text.starts_with("invalid escape") {
        let offset = column.saturating_sub(1).saturating_sub(1);
        return format!("Invalid \\escape: {}", at(offset));
    }
    if text.starts_with("control character") {
        let offset = column.saturating_sub(1);
        return format!("Invalid control character at: {}", at(offset));
    }
    text
}

/// `serde_json` reports EOF with the number of characters consumed in the current line; resolve
/// that to an absolute character offset.
fn eof_offset(chars: &[char], line: usize, column: usize) -> usize {
    let mut current_line = 1;
    let mut line_start = 0;
    for (index, character) in chars.iter().enumerate() {
        if current_line == line {
            return (line_start + column).min(chars.len());
        }
        if *character == '\n' {
            current_line += 1;
            line_start = index + 1;
        }
    }
    if current_line == line {
        (line_start + column).min(chars.len())
    } else {
        chars.len()
    }
}

/// Whether a character offset is the start of a line.
fn is_line_break(character: char) -> bool {
    character == '\n'
}

/// Python `json.JSONDecodeError`'s `line N column C (char P)` suffix for an absolute offset.
fn position(chars: &[char], offset: usize) -> String {
    let offset = offset.min(chars.len());
    let mut line = 1;
    let mut line_start = 0;
    for (index, character) in chars.iter().enumerate().take(offset) {
        if is_line_break(*character) {
            line += 1;
            line_start = index + 1;
        }
    }
    let column = offset - line_start + 1;
    format!("line {line} column {column} (char {offset})")
}

fn last_non_space(chars: &[char], end: usize) -> Option<(usize, char)> {
    let mut index = end.min(chars.len());
    while index > 0 {
        index -= 1;
        if !python_strip(&chars[index].to_string()).is_empty() {
            return Some((index, chars[index]));
        }
    }
    None
}

fn token_start(chars: &[char], end: usize) -> usize {
    let mut index = end.min(chars.len());
    while index > 0 {
        let character = chars[index - 1];
        if character.is_ascii_alphanumeric() || "+-.eE".contains(character) {
            index -= 1;
        } else {
            break;
        }
    }
    index
}

/// The longest prefix of `token` that forms a complete JSON number (`0`, `-1`, `12.5`, `1e3`).
fn json_number_prefix_len(token: &[char]) -> usize {
    let mut index = 0;
    if token.get(index) == Some(&'-') {
        index += 1;
    }
    let integer_start = index;
    if token.get(index) == Some(&'0') {
        index += 1;
    } else if token.get(index).is_some_and(char::is_ascii_digit) {
        while token.get(index).is_some_and(char::is_ascii_digit) {
            index += 1;
        }
    }
    if index == integer_start {
        return 0;
    }
    let mut consumed = index;
    if token.get(index) == Some(&'.') && token.get(index + 1).is_some_and(char::is_ascii_digit) {
        index += 1;
        while token.get(index).is_some_and(char::is_ascii_digit) {
            index += 1;
        }
        consumed = index;
    }
    if matches!(token.get(index), Some('e') | Some('E')) {
        let mut exponent = index + 1;
        if matches!(token.get(exponent), Some('+') | Some('-')) {
            exponent += 1;
        }
        if token.get(exponent).is_some_and(char::is_ascii_digit) {
            while token.get(exponent).is_some_and(char::is_ascii_digit) {
                exponent += 1;
            }
            consumed = exponent;
        }
    }
    consumed
}

fn eof_value_error(chars: &[char], end: usize) -> String {
    let content_end = {
        let mut index = end.min(chars.len());
        while index > 0 && python_strip(&chars[index - 1].to_string()).is_empty() {
            index -= 1;
        }
        index
    };
    let start = token_start(chars, content_end);
    if start == content_end {
        let container = container_stack(chars, content_end).last().copied();
        let message = match last_non_space(chars, content_end).map(|(_, character)| character) {
            Some('{') => "Expecting property name enclosed in double quotes",
            Some(',') if container == Some('{') => {
                "Expecting property name enclosed in double quotes"
            }
            _ => "Expecting value",
        };
        return format!("{message}: {}", position(chars, end));
    }
    let token = &chars[start..content_end];
    if token.iter().all(char::is_ascii_alphabetic) {
        return format!("Expecting value: {}", position(chars, start));
    }
    let prefix = json_number_prefix_len(token);
    if prefix == 0 {
        format!("Expecting value: {}", position(chars, start))
    } else {
        format!("Extra data: {}", position(chars, start + prefix))
    }
}

/// The innermost unclosed `{`/`[` at an offset, ignoring brackets inside JSON strings.
fn container_stack(chars: &[char], end: usize) -> Vec<char> {
    let mut stack = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    for character in chars.iter().take(end) {
        if in_string {
            if escaped {
                escaped = false;
            } else if *character == '\\' {
                escaped = true;
            } else if *character == '"' {
                in_string = false;
            }
            continue;
        }
        match character {
            '"' => in_string = true,
            '{' => stack.push('{'),
            '[' => stack.push('['),
            '}' => {
                stack.pop();
            }
            ']' => {
                stack.pop();
            }
            _ => {}
        }
    }
    stack
}

/// Whether the last string token before `end` was an object key (so a `:` is expected next).
fn string_is_key(chars: &[char], end: usize) -> bool {
    let Some(close) = previous_unescaped_quote(chars, end) else {
        return false;
    };
    let Some(open) = previous_unescaped_quote(chars, close) else {
        return false;
    };
    last_non_space(chars, open).is_some_and(|(_, character)| character == '{' || character == ',')
}

/// The closest unescaped `"` strictly before `before`.
fn previous_unescaped_quote(chars: &[char], before: usize) -> Option<usize> {
    let mut index = before.min(chars.len());
    while index > 0 {
        index -= 1;
        if chars[index] == '"' {
            let escapes = chars[..index]
                .iter()
                .rev()
                .take_while(|character| **character == '\\')
                .count();
            if escapes % 2 == 0 {
                return Some(index);
            }
        }
    }
    None
}

/// The start of an unterminated JSON string that ends at `end` (scan back to the unescaped quote).
fn unterminated_string_start(chars: &[char], end: usize) -> usize {
    previous_unescaped_quote(chars, end).unwrap_or(0)
}

/// The `strerror` text Python puts inside `[Errno N] ...`: mapped for the errno values file I/O
/// hits in practice, falling back to the OS message.
fn python_strerror(code: i32) -> String {
    let text = match code {
        1 => "Operation not permitted",
        2 => "No such file or directory",
        5 => "Input/output error",
        9 => "Bad file descriptor",
        13 => "Permission denied",
        17 => "File exists",
        20 => "Not a directory",
        21 => "Is a directory",
        22 => "Invalid argument",
        28 => "No space left on device",
        30 => "Read-only file system",
        36 => "File name too long",
        40 => "Too many levels of symbolic links",
        _ => "",
    };
    if text.is_empty() {
        let fallback = std::io::Error::from_raw_os_error(code).to_string();
        match fallback.rfind(" (os error ") {
            Some(position) => fallback[..position].to_string(),
            None => fallback,
        }
    } else {
        text.to_string()
    }
}

/// Render an [`std::io::Error`] the way Python's `OSError.__str__` does for a single filename:
/// `[Errno 2] No such file or directory: '/path'`.
pub fn python_os_error(error: &std::io::Error, filename: &str) -> String {
    match error.raw_os_error() {
        Some(code) => format!(
            "[Errno {code}] {}: {}",
            python_strerror(code),
            py_str_repr(filename)
        ),
        None => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_matches_python_json_dumps() {
        assert_eq!(quote("plain"), "\"plain\"");
        assert_eq!(quote("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote("a\\b"), "\"a\\\\b\"");
        assert_eq!(quote("a\nb"), "\"a\\nb\"");
        assert_eq!(quote("a\tb"), "\"a\\tb\"");
        assert_eq!(quote("a\rb"), "\"a\\rb\"");
        assert_eq!(quote("a\u{08}b"), "\"a\\bb\"");
        assert_eq!(quote("a\u{0c}b"), "\"a\\fb\"");
        assert_eq!(quote("a\u{00}b"), "\"a\\u0000b\"");
        assert_eq!(quote("a\u{1f}b"), "\"a\\u001fb\"");
        // ensure_ascii=False leaves non-ASCII and DEL alone.
        assert_eq!(quote("中文"), "\"中文\"");
        assert_eq!(quote("😀"), "\"😀\"");
        assert_eq!(quote("a\u{7f}b"), "\"a\u{7f}b\"");
        assert_eq!(quote("<!-- x -->"), "\"<!-- x -->\"");
        assert_eq!(quote("a/b"), "\"a/b\"");
    }

    #[test]
    fn quote_ascii_matches_python_json_dumps() {
        assert_eq!(quote_ascii("plain"), "\"plain\"");
        assert_eq!(quote_ascii("a\nb"), "\"a\\nb\"");
        assert_eq!(quote_ascii("héllo"), "\"h\\u00e9llo\"");
        assert_eq!(quote_ascii("☃"), "\"\\u2603\"");
        assert_eq!(quote_ascii("😀"), "\"\\ud83d\\ude00\"");
        assert_eq!(quote_ascii("a\u{7f}b"), "\"a\\u007fb\"");
        assert_eq!(quote_ascii("a\u{01}b"), "\"a\\u0001b\"");
        assert_eq!(quote_ascii("a/b"), "\"a/b\"");
    }

    #[test]
    fn shlex_quote_matches_python() {
        assert_eq!(shlex_quote("plain"), "plain");
        assert_eq!(shlex_quote("stage:ready"), "stage:ready");
        assert_eq!(
            shlex_quote("{\"labels\": [\"stage:ready\"]}"),
            "'{\"labels\": [\"stage:ready\"]}'"
        );
        assert_eq!(shlex_quote("a b"), "'a b'");
        assert_eq!(shlex_quote("a'b"), "'a'\"'\"'b'");
        assert_eq!(shlex_quote(""), "''");
    }

    #[test]
    fn python_repr_matches_python() {
        assert_eq!(py_str_repr("owner/repo"), "'owner/repo'");
        assert_eq!(py_str_repr("veri'fied"), "\"veri'fied\"");
        assert_eq!(py_str_repr("a\"b"), "'a\"b'");
        assert_eq!(py_str_repr("a\nb"), "'a\\nb'");
        assert_eq!(py_str_repr("中文"), "'中文'");
        assert_eq!(py_str_repr("\u{01}"), "'\\x01'");
        assert_eq!(py_str_repr("a\\b"), "'a\\\\b'");
    }

    #[test]
    fn py_str_matches_python_str() {
        assert_eq!(py_str(&Value::Null), "None");
        assert_eq!(py_str(&Value::Bool(true)), "True");
        assert_eq!(py_str(&Value::Bool(false)), "False");
        assert_eq!(py_str(&Value::from(123)), "123");
        assert_eq!(py_str(&Value::from("x")), "x");
        assert_eq!(
            py_str(&Value::Array(vec![Value::from(1), Value::from("a")])),
            "[1, 'a']"
        );
        assert_eq!(py_str(&Value::Array(vec![])), "[]");
    }

    #[test]
    fn tuple_and_list_repr_match_python() {
        assert_eq!(
            py_tuple(&["pass", "fail", "blocked", "needs_owner"]),
            "('pass', 'fail', 'blocked', 'needs_owner')"
        );
        assert_eq!(
            py_list(&["stage:backlog".to_string(), "stage:ready".to_string()]),
            "['stage:backlog', 'stage:ready']"
        );
        assert_eq!(py_list(&[]), "[]");
    }

    #[test]
    fn python_int_matches_python_coercion() {
        assert_eq!(python_int(&Value::from(42)), Some(42));
        assert_eq!(python_int(&Value::from(1.5)), Some(1));
        assert_eq!(python_int(&Value::from(-1.5)), Some(-1));
        assert_eq!(python_int(&Value::from(" 42 ")), Some(42));
        assert_eq!(python_int(&Value::from("1_0")), Some(10));
        assert_eq!(python_int(&Value::from(true)), Some(1));
        assert_eq!(python_int(&Value::from("x")), None);
        assert_eq!(python_int(&Value::Null), None);
        assert_eq!(python_int(&serde_json::json!([1])), None);
    }

    #[test]
    fn py_truthy_matches_python_bool() {
        assert!(!py_truthy(&Value::Null));
        assert!(py_truthy(&Value::Bool(true)));
        assert!(!py_truthy(&Value::Bool(false)));
        assert!(!py_truthy(&Value::from(0)));
        assert!(py_truthy(&Value::from(1)));
        assert!(!py_truthy(&Value::from("")));
        assert!(py_truthy(&Value::from("x")));
        assert!(!py_truthy(&Value::Array(Vec::new())));
        assert!(py_truthy(&serde_json::json!([1])));
        assert!(!py_truthy(&serde_json::json!({})));
        assert!(py_truthy(&serde_json::json!({"a": 1})));
    }

    #[test]
    fn json_decode_errors_match_python_phrasing() {
        // Vectors generated from the Python `json` module this mapping mirrors.
        let cases = [
            ("", "Expecting value: line 1 column 1 (char 0)"),
            ("   ", "Expecting value: line 1 column 4 (char 3)"),
            (
                "{bad json",
                "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)",
            ),
            (
                "{\"a\":1,}",
                "Expecting property name enclosed in double quotes: line 1 column 8 (char 7)",
            ),
            (
                "{\"a\" 1}",
                "Expecting ':' delimiter: line 1 column 6 (char 5)",
            ),
            ("{\"a\":1} extra", "Extra data: line 1 column 9 (char 8)"),
            ("[1,]", "Expecting value: line 1 column 4 (char 3)"),
            ("{\"a\":", "Expecting value: line 1 column 6 (char 5)"),
            ("nul", "Expecting value: line 1 column 1 (char 0)"),
            ("tru", "Expecting value: line 1 column 1 (char 0)"),
            ("fals", "Expecting value: line 1 column 1 (char 0)"),
            ("{\"a\":nul", "Expecting value: line 1 column 6 (char 5)"),
            ("truue", "Expecting value: line 1 column 1 (char 0)"),
            ("12e", "Extra data: line 1 column 3 (char 2)"),
            ("1.", "Extra data: line 1 column 2 (char 1)"),
            ("-", "Expecting value: line 1 column 1 (char 0)"),
            ("1e", "Extra data: line 1 column 2 (char 1)"),
            ("-1e", "Extra data: line 1 column 3 (char 2)"),
            (
                "{\"a\":1",
                "Expecting ',' delimiter: line 1 column 7 (char 6)",
            ),
            (
                "{\"a\":1,",
                "Expecting property name enclosed in double quotes: line 1 column 8 (char 7)",
            ),
            (
                "{\"a\":1 \"b\"}",
                "Expecting ',' delimiter: line 1 column 8 (char 7)",
            ),
            (
                "{\"a\":\"b\"",
                "Expecting ',' delimiter: line 1 column 9 (char 8)",
            ),
            (
                "{\"a\":1,\"b\"",
                "Expecting ':' delimiter: line 1 column 11 (char 10)",
            ),
            ("[1", "Expecting ',' delimiter: line 1 column 3 (char 2)"),
            (
                "{",
                "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)",
            ),
            ("[", "Expecting value: line 1 column 2 (char 1)"),
            ("[1,2,", "Expecting value: line 1 column 6 (char 5)"),
            (
                "[\"a\"",
                "Expecting ',' delimiter: line 1 column 5 (char 4)",
            ),
            (
                "{\"a",
                "Unterminated string starting at: line 1 column 2 (char 1)",
            ),
            (
                "\"abc",
                "Unterminated string starting at: line 1 column 1 (char 0)",
            ),
            (
                "{\"a\":\"b",
                "Unterminated string starting at: line 1 column 6 (char 5)",
            ),
            ("[01]", "Expecting ',' delimiter: line 1 column 3 (char 2)"),
            ("01", "Extra data: line 1 column 2 (char 1)"),
        ];
        for (raw, expected) in cases {
            let error = serde_json::from_str::<serde_json::Value>(raw).expect_err("invalid JSON");
            assert_eq!(python_json_error(&error, raw), expected, "input {raw:?}");
        }
    }

    #[test]
    fn os_errors_match_python() {
        let not_found = std::io::Error::from_raw_os_error(2);
        assert_eq!(
            python_os_error(&not_found, "/no/such/file"),
            "[Errno 2] No such file or directory: '/no/such/file'"
        );
        let denied = std::io::Error::from_raw_os_error(13);
        assert_eq!(
            python_os_error(&denied, "/root/x"),
            "[Errno 13] Permission denied: '/root/x'"
        );
        let is_directory = std::io::Error::from_raw_os_error(21);
        assert_eq!(
            python_os_error(&is_directory, "/tmp"),
            "[Errno 21] Is a directory: '/tmp'"
        );
    }
}
