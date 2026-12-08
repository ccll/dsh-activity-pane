//! Python-compatible text and path helpers for `crafty check`.
//!
//! `crafty_check.py` is line-oriented and regex-driven; the crate deliberately has no regex
//! dependency, so the small CPython regular expressions the checker uses are hand-written scanners
//! here. Every function names the Python it mirrors; the differential harness
//! (`tests/parity_check.rs`) is the oracle for the scanning edge cases.

use std::path::Path;

use crate::pyjson::{python_isspace, python_strip};

/// Python `read(path)`: UTF-8 with replacement of invalid bytes, `None` on an OS error.
pub(crate) fn read_text(path: &Path) -> Option<String> {
    std::fs::read(path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// Python `str.splitlines()` boundaries (CPython recognises all of these).
fn is_line_boundary(character: char) -> bool {
    matches!(
        character,
        '\n' | '\r'
            | '\u{0b}'
            | '\u{0c}'
            | '\u{1c}'
            | '\u{1d}'
            | '\u{1e}'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// Python `str.splitlines()`.
pub(crate) fn python_splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut characters = text.char_indices().peekable();
    while let Some((index, character)) = characters.next() {
        if is_line_boundary(character) {
            lines.push(&text[start..index]);
            let mut next_start = index + character.len_utf8();
            if character == '\r' {
                if let Some((next_index, '\n')) = characters.peek().copied() {
                    characters.next();
                    next_start = next_index + 1;
                }
            }
            start = next_start;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// `(byte_offset, line)` pairs for Python `splitlines()`; lets heading scans slice by byte.
fn lines_with_offsets(text: &str) -> Vec<(usize, &str)> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut characters = text.char_indices().peekable();
    while let Some((index, character)) = characters.next() {
        if is_line_boundary(character) {
            lines.push((start, &text[start..index]));
            let mut next_start = index + character.len_utf8();
            if character == '\r' {
                if let Some((next_index, '\n')) = characters.peek().copied() {
                    characters.next();
                    next_start = next_index + 1;
                }
            }
            start = next_start;
        }
    }
    if start < text.len() {
        lines.push((start, &text[start..]));
    }
    lines
}

/// Byte offset just past the end of the line that starts at `offset` (including its separator).
fn line_advance(text: &str, offset: usize, line: &str) -> usize {
    let mut end = offset + line.len();
    while let Some(character) = text[end..].chars().next() {
        if is_line_boundary(character) {
            end += character.len_utf8();
            if character == '\r' && text[end..].starts_with('\n') {
                end += 1;
            }
        } else {
            break;
        }
    }
    end
}

/// Python `str.strip(chars)` for a fixed character set.
pub(crate) fn strip_chars<'a>(value: &'a str, characters: &str) -> &'a str {
    value.trim_matches(|character| characters.contains(character))
}

/// Python `repo_path`: drop one leading `./` (a prefix, not the `lstrip("./")` character set).
pub(crate) fn repo_path(value: &str) -> &str {
    value.strip_prefix("./").unwrap_or(value)
}

pub(crate) fn is_absolute(value: &str) -> bool {
    value.starts_with('/')
}

/// Python `posixpath.dirname`.
pub(crate) fn dirname(value: &str) -> &str {
    match value.rfind('/') {
        Some(index) => &value[..index],
        None => "",
    }
}

/// Python `posixpath.join` for the repository-relative paths the checker builds.
pub(crate) fn join_path(base: &str, child: &str) -> String {
    if child.starts_with('/') {
        return child.to_string();
    }
    if base.is_empty() {
        return child.to_string();
    }
    if base.ends_with('/') {
        format!("{base}{child}")
    } else {
        format!("{base}/{child}")
    }
}

/// Python `posixpath.normpath` for slash-separated repository paths.
pub(crate) fn normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let mut initial_slashes = 0;
    if path.starts_with('/') {
        initial_slashes = if path.starts_with("//") && !path.starts_with("///") {
            2
        } else {
            1
        };
    }
    let mut components: Vec<&str> = Vec::new();
    for component in path.split('/') {
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." {
            if initial_slashes == 0 && components.is_empty() {
                components.push(component);
            } else if components.last().is_some_and(|last| *last != "..") {
                components.pop();
            } else if initial_slashes == 0 {
                components.push(component);
            }
            continue;
        }
        components.push(component);
    }
    let mut normalized = components.join("/");
    if initial_slashes > 0 {
        normalized = format!("{}{normalized}", "/".repeat(initial_slashes));
    }
    if normalized.is_empty() {
        ".".to_string()
    } else {
        normalized
    }
}

/// Python `os.path.relpath(path, start)` over slash-separated path strings.
pub(crate) fn relative_path(path: &str, start: &str) -> String {
    let path = normpath(path);
    let start = normpath(start);
    let path_components: Vec<&str> = path.split('/').collect();
    let start_components: Vec<&str> = start.split('/').collect();
    let mut common = 0;
    while common < path_components.len()
        && common < start_components.len()
        && path_components[common] == start_components[common]
    {
        common += 1;
    }
    let mut parts: Vec<&str> = vec![".."; start_components.len() - common];
    parts.extend_from_slice(&path_components[common..]);
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

/// Python `os.path.relpath(path, root)` with the separators normalised to `/` (the checker's `rel`).
pub(crate) fn rel(root: &Path, path: &Path) -> String {
    relative_path(&path_string(path), &path_string(root))
}

pub(crate) fn path_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Python `str.strip()` (Unicode whitespace, not the ASCII-only `trim`).
pub(crate) fn py_strip(value: &str) -> &str {
    python_strip(value)
}

/// Python `str.strip('"')` / `str.strip("'")` in the front-matter parser.
fn strip_quote(value: &str, quote: char) -> &str {
    value.trim_matches(|character| character == quote)
}

/// Python `strip_fences`: `(line, in_fence)` pairs for fenced code blocks.
pub(crate) fn strip_fences(text: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for line in python_splitlines(text) {
        let stripped = line.trim_start_matches(python_isspace);
        if stripped.starts_with("```") || stripped.starts_with("~~~") {
            in_fence = !in_fence;
            out.push((line, true));
            continue;
        }
        out.push((line, in_fence));
    }
    out
}

/// Python `front_matter(text)`: the leading `---` block fields, first-seen key order.
pub(crate) fn front_matter(text: &str) -> Option<Vec<(String, String)>> {
    if !text.starts_with("---") {
        return None;
    }
    let marker = text.find("\n---")?;
    let body = &text[..marker];
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in python_splitlines(body).into_iter().skip(1) {
        if let Some((key, value)) = front_matter_field(line) {
            match fields.iter_mut().find(|(name, _)| *name == key) {
                Some(entry) => entry.1 = value,
                None => fields.push((key, value)),
            }
        }
    }
    Some(fields)
}

/// `^([A-Za-z0-9_-]+)\s*:\s*(.*)$` for one front-matter line.
fn front_matter_field(line: &str) -> Option<(String, String)> {
    let characters: Vec<char> = line.chars().collect();
    let mut index = 0;
    while index < characters.len()
        && (characters[index].is_ascii_alphanumeric()
            || characters[index] == '_'
            || characters[index] == '-')
    {
        index += 1;
    }
    if index == 0 {
        return None;
    }
    let key: String = characters[..index].iter().collect();
    while characters.get(index).copied().is_some_and(python_isspace) {
        index += 1;
    }
    if characters.get(index) != Some(&':') {
        return None;
    }
    index += 1;
    while characters.get(index).copied().is_some_and(python_isspace) {
        index += 1;
    }
    let value: String = characters[index..].iter().collect();
    let value = strip_quote(strip_quote(py_strip(&value), '"'), '\'');
    Some((key, value.to_string()))
}

pub(crate) fn field<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Python `CODE_SPAN.findall`: `` `...` `` spans without backticks or newlines inside.
pub(crate) fn code_spans(text: &str) -> Vec<&str> {
    let mut spans = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'`' {
            index += 1;
            continue;
        }
        let mut end = index + 1;
        while end < bytes.len() && bytes[end] != b'`' && bytes[end] != b'\n' {
            end += 1;
        }
        if end < bytes.len() && bytes[end] == b'`' && end > index + 1 {
            spans.push(&text[index + 1..end]);
            index = end + 1;
        } else {
            index += 1;
        }
    }
    spans
}

/// First `GENERATED_CMD` code span (`` `([^`\n]+)` ``) inside a captured comment body.
pub(crate) fn first_code_span(text: &str) -> Option<&str> {
    code_spans(text).into_iter().next()
}

/// Python `MARKDOWN_LINK.findall`: ``](target)`` without whitespace or `)` inside.
pub(crate) fn markdown_links(text: &str) -> Vec<String> {
    let mut links = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0;
    while index + 1 < bytes.len() {
        if bytes[index] != b']' || bytes[index + 1] != b'(' {
            index += 1;
            continue;
        }
        let start = index + 2;
        let mut end = start;
        let mut closing = false;
        for (offset, character) in text[start..].char_indices() {
            if character == ')' {
                end = start + offset;
                closing = true;
                break;
            }
            if python_isspace(character) {
                end = start + offset;
                closing = false;
                break;
            }
            end = start + offset + character.len_utf8();
        }
        if closing && end > start {
            links.push(text[start..end].to_string());
            index = end + 1;
        } else {
            let _ = end;
            index += 1;
        }
    }
    links
}

/// Python `mentions_in(text)`: code spans and Markdown link targets outside fenced blocks.
pub(crate) fn mentions_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (line, in_fence) in strip_fences(text) {
        if in_fence {
            continue;
        }
        for span in code_spans(line) {
            out.push(span.to_string());
        }
        for link in markdown_links(line) {
            out.push(link);
        }
    }
    out
}

/// Python `\w` (Unicode word character) for the boundary checks.
pub(crate) fn word_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

pub(crate) fn boundary_before(text: &str, index: usize) -> bool {
    match text[..index].chars().next_back() {
        Some(character) => !word_character(character),
        None => true,
    }
}

pub(crate) fn boundary_after(text: &str, index: usize) -> bool {
    match text[index..].chars().next() {
        Some(character) => !word_character(character),
        None => true,
    }
}

/// First `count` characters of a Python slice (the checker truncates messages this way).
pub(crate) fn slice_chars(value: &str, count: usize) -> String {
    value.chars().take(count).collect()
}

/// Python `OWNER_ACTION.search(line)`: the line names an `OWNER ACTION:` marker (case-insensitive
/// in Python because the pattern carries `(?i)`).
pub(crate) fn owner_action_line(line: &str) -> bool {
    const MARKER: &str = "owner action:";
    let lower = line.to_lowercase();
    let mut search = 0;
    while let Some(offset) = lower[search..].find(MARKER) {
        let absolute = search + offset;
        if boundary_before(&lower, absolute) {
            return true;
        }
        search = absolute + 1;
    }
    false
}

/// Python `ROUTER_ROW.match(line)`: the line starts a Markdown table row.
pub(crate) fn router_row(line: &str) -> bool {
    line.trim_start_matches(python_isspace).starts_with('|')
}

/// Python `README_SKILL_LINK.findall(line)`.
pub(crate) fn readme_skill_links(line: &str) -> Vec<String> {
    const PREFIX: &str = ".agents/skills/";
    const SUFFIX: &str = "/SKILL.md)";
    let mut links = Vec::new();
    let bytes = line.as_bytes();
    let mut index = 0;
    while index + 1 < bytes.len() {
        if bytes[index] != b']' || bytes[index + 1] != b'(' {
            index += 1;
            continue;
        }
        let mut start = index + 2;
        if line[start..].starts_with(PREFIX) {
            start += PREFIX.len();
        }
        let mut end = start;
        while end < bytes.len() && skill_name_character(bytes[end] as char) {
            end += 1;
        }
        if end > start && line[end..].starts_with(SUFFIX) {
            links.push(line[start..end].to_string());
            index = end + SUFFIX.len();
        } else {
            index += 1;
        }
    }
    links
}

fn skill_name_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
}

/// Python `README_SKILL_CELL.findall(line)`; at most one match because `^` anchors the line.
pub(crate) fn readme_skill_cell(line: &str) -> Option<String> {
    let characters: Vec<char> = line.chars().collect();
    let mut index = 0;
    while characters.get(index).copied().is_some_and(python_isspace) {
        index += 1;
    }
    if characters.get(index) != Some(&'|') {
        return None;
    }
    index += 1;
    while characters.get(index).copied().is_some_and(python_isspace) {
        index += 1;
    }
    if characters.get(index) == Some(&'`') {
        index += 1;
    }
    let start = index;
    while characters
        .get(index)
        .copied()
        .is_some_and(skill_name_character)
    {
        index += 1;
    }
    if index == start {
        return None;
    }
    let name: String = characters[start..index].iter().collect();
    if characters.get(index) == Some(&'`') {
        index += 1;
    }
    while characters.get(index).copied().is_some_and(python_isspace) {
        index += 1;
    }
    (characters.get(index) == Some(&'|')).then_some(name)
}

// --------------------------------------------------------------------------- headings and rules

/// Python `(?m)^#{1..=max}\s`.
fn heading_line(line: &str, max_hashes: usize) -> bool {
    let characters: Vec<char> = line.chars().collect();
    let mut hashes = 0;
    while characters.get(hashes) == Some(&'#') && hashes < max_hashes {
        hashes += 1;
    }
    if hashes == 0 || (hashes == max_hashes && characters.get(hashes) == Some(&'#')) {
        return false;
    }
    characters.get(hashes).copied().is_some_and(python_isspace)
}

/// Python `HARD_SECTION.match(line)`: `^#{2,3}\s*(?:\d+[.、]?\s*)?(?:hard rules|硬规则).*$`.
fn hard_heading(line: &str) -> bool {
    let characters: Vec<char> = line.chars().collect();
    let mut hashes = 0;
    while characters.get(hashes) == Some(&'#') && hashes < 3 {
        hashes += 1;
    }
    if hashes < 2 || characters.get(hashes) == Some(&'#') {
        return false;
    }
    let mut index = hashes;
    while characters.get(index).copied().is_some_and(python_isspace) {
        index += 1;
    }
    let mut digits = 0;
    while characters
        .get(index + digits)
        .is_some_and(char::is_ascii_digit)
    {
        digits += 1;
    }
    if digits > 0 {
        index += digits;
        if characters.get(index) == Some(&'.') || characters.get(index) == Some(&'、') {
            index += 1;
        }
        while characters.get(index).copied().is_some_and(python_isspace) {
            index += 1;
        }
    }
    let rest: String = characters[index..].iter().collect();
    rest.to_lowercase().starts_with("hard rules") || rest.starts_with("硬规则")
}

/// The section body after a heading match up to the next `#{1..=max}\s` line (or the end).
fn section_after(text: &str, start: usize, max_hashes: usize) -> &str {
    let mut offset = start;
    let mut last_end = start;
    for (line_start, line) in lines_with_offsets(&text[start..]) {
        let absolute = start + line_start;
        if heading_line(line, max_hashes) {
            return &text[start..absolute];
        }
        offset = absolute;
        last_end = line_advance(text, absolute, line);
    }
    let _ = offset;
    let _ = last_end;
    &text[start..]
}

/// Python `hard_rules(agents_text)`: numbered/bulleted rules from the hard-rules section.
pub(crate) fn hard_rules(agents_text: &str) -> Vec<String> {
    let Some((start, _)) = hard_section_start(agents_text) else {
        return Vec::new();
    };
    let section = section_after(agents_text, start, 3);
    let mut rules = Vec::new();
    for line in python_splitlines(section) {
        if hard_rule_line(line).is_some() {
            rules.push(py_strip(line).to_string());
        }
    }
    rules
}

/// `(position after the hard-rules heading line's last character, ...)`.
fn hard_section_start(text: &str) -> Option<(usize, ())> {
    for (line_start, line) in lines_with_offsets(text) {
        if hard_heading(line) {
            // Python's match ends where the heading line ends (before its separator).
            return Some((line_start + line.len(), ()));
        }
    }
    None
}

/// Python `HARD_RULE_LINE.match(line)`: `^\s*(?:\d+\.|-)\s+(.*)$`.
fn hard_rule_line(line: &str) -> Option<&str> {
    let characters: Vec<char> = line.chars().collect();
    let mut index = 0;
    while characters.get(index).copied().is_some_and(python_isspace) {
        index += 1;
    }
    let mut digits = 0;
    while characters
        .get(index + digits)
        .is_some_and(char::is_ascii_digit)
    {
        digits += 1;
    }
    if digits > 0 && characters.get(index + digits) == Some(&'.') {
        index += digits + 1;
    } else if characters.get(index) == Some(&'-') {
        index += 1;
    } else {
        return None;
    }
    let whitespace_start = index;
    while characters.get(index).copied().is_some_and(python_isspace) {
        index += 1;
    }
    if index == whitespace_start {
        return None;
    }
    Some(
        &line[characters[..index]
            .iter()
            .map(|c| c.len_utf8())
            .sum::<usize>()..],
    )
}

/// Python `hard_rule_rows(agents_text)`: `| rule | enforcer |` rows from the hard-rules section.
pub(crate) fn hard_rule_rows(agents_text: &str) -> Vec<(String, String)> {
    let Some((start, _)) = hard_section_start(agents_text) else {
        return Vec::new();
    };
    let section = section_after(agents_text, start, 3);
    let mut rows = Vec::new();
    for line in python_splitlines(section) {
        let line = py_strip(line);
        if !line.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = strip_chars(line, "|").split('|').map(py_strip).collect();
        if cells.len() < 2 {
            continue;
        }
        if cells
            .iter()
            .all(|cell| separator_cell(&cell.replace(' ', "")))
        {
            continue;
        }
        let first = cells[0];
        let rule = if is_all_digits(first) {
            cells[1]
        } else {
            first
        };
        let enforcer = if cells.len() >= 3 { cells[2] } else { "" };
        if rule.is_empty()
            || rule.starts_with('#')
            || rule.to_lowercase() == "rule"
            || rule == "规则"
        {
            continue;
        }
        rows.push((rule.to_string(), enforcer.to_string()));
    }
    rows
}

fn is_all_digits(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|character| character.is_ascii_digit())
}

/// Python `re.fullmatch(r":?-{2,}:?", cell)` after removing spaces.
fn separator_cell(value: &str) -> bool {
    let trimmed = value.strip_prefix(':').unwrap_or(value);
    let trimmed = trimmed.strip_suffix(':').unwrap_or(trimmed);
    trimmed.len() >= 2 && trimmed.chars().all(|character| character == '-')
}

const TIER_WORDS: [&str; 7] = ["check", "deny", "declare", "judge", "mech", "semi", "doc"];

/// Python `HARD_RULE_TAG.search(rule)`: the strength tag's captured tier.
pub(crate) fn hard_rule_tag(rule: &str) -> Option<String> {
    for (dash_index, character) in rule.char_indices() {
        if !matches!(character, '-' | '—' | '–') {
            continue;
        }
        let mut index = dash_index + character.len_utf8();
        index = skip_whitespace(rule, index);
        for tier in TIER_WORDS {
            if let Some(tier_end) = starts_with_ignore_ascii_case(rule, index, tier) {
                let after = skip_whitespace(rule, tier_end);
                if rule[after..].starts_with(':') {
                    return Some(tier.to_string());
                }
            }
        }
    }
    None
}

/// Python `TIER_ALIASES.get(tier, tier)`.
pub(crate) fn tier_alias(tier: &str) -> &str {
    match tier {
        "mech" => "check",
        "semi" => "declare",
        "doc" => "judge",
        other => other,
    }
}

fn skip_whitespace(text: &str, mut index: usize) -> usize {
    while let Some(character) = text.get(index..).and_then(|rest| rest.chars().next()) {
        if !python_isspace(character) {
            break;
        }
        index += character.len_utf8();
    }
    index
}

fn starts_with_ignore_ascii_case(text: &str, index: usize, prefix: &str) -> Option<usize> {
    let candidate = text.get(index..)?;
    if candidate.get(..prefix.len())?.eq_ignore_ascii_case(prefix) {
        Some(index + prefix.len())
    } else {
        None
    }
}

// --------------------------------------------------------------------------- authority / constraints

/// Python `AUTHORITY_HEADING.search(text)`: `(start_of_heading, byte_end_of_phrase)`.
pub(crate) fn authority_heading(text: &str) -> Option<(usize, usize)> {
    for (line_start, line) in lines_with_offsets(text) {
        let characters: Vec<char> = line.chars().collect();
        let mut hashes = 0;
        while characters.get(hashes) == Some(&'#') && hashes < 3 {
            hashes += 1;
        }
        if hashes < 2 || characters.get(hashes) == Some(&'#') {
            continue;
        }
        let mut index = hashes;
        while characters.get(index).copied().is_some_and(python_isspace) {
            index += 1;
        }
        let prefix_bytes: usize = characters[..index]
            .iter()
            .map(|character| character.len_utf8())
            .sum();
        let rest: String = characters[index..].iter().collect();
        let rest_lower = rest.to_lowercase();
        let length = if rest.starts_with("权威顺序") {
            "权威顺序".len()
        } else if rest_lower.starts_with("authority order") {
            "authority order".len()
        } else {
            continue;
        };
        let byte_end = line_start + prefix_bytes + length;
        if boundary_after(text, byte_end) {
            return Some((line_start, byte_end));
        }
    }
    None
}

/// The section after a heading position up to the next `#{1,3}\s` line.
pub(crate) fn section_after_heading(text: &str, start: usize) -> &str {
    section_after(text, start, 3)
}

/// Python `REFERENCE_NEVER_WINS.search(section)`.
pub(crate) fn reference_never_wins(section: &str) -> bool {
    let lower = section.to_lowercase();
    if word_literal(&lower, "never") || word_literal(&lower, "wins") {
        return true;
    }
    if section.contains("永不") {
        return true;
    }
    for (index, _) in section.match_indices('不') {
        let rest = &section[index + '不'.len_utf8()..];
        let mut consumed = 0;
        let mut characters = rest.char_indices();
        loop {
            let tail = &rest[consumed..];
            if tail.starts_with("优先") || tail.starts_with("权威") {
                return true;
            }
            match characters.next() {
                Some((_, character)) => {
                    if character == '\n' || consumed >= 6 {
                        break;
                    }
                    consumed += character.len_utf8();
                }
                None => break,
            }
        }
    }
    false
}

/// A literal with Python `\b` boundaries on both sides (text already case-folded by the caller).
fn word_literal(text: &str, literal: &str) -> bool {
    let mut search = 0;
    while let Some(offset) = text[search..].find(literal) {
        let absolute = search + offset;
        let after = absolute + literal.len();
        if boundary_before(text, absolute) && boundary_after(text, after) {
            return true;
        }
        search = absolute + 1;
    }
    false
}

/// Python `CONSTRAINT_PROSE.search(line)`.
pub(crate) fn constraint_prose(line: &str) -> bool {
    let lower = line.to_lowercase();
    for subject in [
        "agent",
        "agents",
        "contributors",
        "contributor",
        "maintainers",
        "maintainer",
        "implementers",
        "implementer",
        "reviewers",
        "reviewer",
        "operators",
        "operator",
    ] {
        let mut search = 0;
        while let Some(offset) = lower[search..].find(subject) {
            let absolute = search + offset;
            if boundary_before(&lower, absolute) {
                let mut index = absolute + subject.len();
                let whitespace_start = index;
                index = skip_whitespace(&lower, index);
                if index > whitespace_start {
                    let rest = &lower[index..];
                    for verb in [
                        "must not",
                        "should not",
                        "may not",
                        "must",
                        "shall",
                        "are required to",
                    ] {
                        if let Some(end) = starts_with_ignore_ascii_case(rest, 0, verb) {
                            if boundary_after(rest, end) {
                                return true;
                            }
                        }
                    }
                }
            }
            search = absolute + line[absolute..].chars().next().map_or(1, char::len_utf8);
        }
    }
    for subject in ["agent", "贡献者", "维护者", "实现者", "评审者", "操作者"] {
        let mut search = 0;
        while let Some(offset) = line[search..].find(subject) {
            let absolute = search + offset;
            let rest = &line[absolute + subject.len()..];
            let mut consumed = 0;
            let mut characters = rest.char_indices();
            let mut steps = 0;
            loop {
                let tail = &rest[consumed..];
                for negative in ["必须", "禁止", "不得", "不应", "不准", "切勿"] {
                    if tail.starts_with(negative) {
                        return true;
                    }
                }
                if steps >= 12 {
                    break;
                }
                match characters.next() {
                    Some((_, character)) => {
                        if character == '\n' || character == '。' {
                            break;
                        }
                        consumed += character.len_utf8();
                        steps += 1;
                    }
                    None => break,
                }
            }
            search = absolute + line[absolute..].chars().next().map_or(1, char::len_utf8);
        }
    }
    false
}

// --------------------------------------------------------------------------- rule text normalization

/// Python `normalize_rule_text`.
pub(crate) fn normalize_rule_text(text: &str) -> String {
    let text = strip_rule_prefix(text);
    let text = remove_rule_enforcer_suffix(&text);
    let text = remove_enforced_by(&text);
    let text = remove_rule_ids(&text);
    let text: String = text
        .chars()
        .map(|character| {
            if matches!(character, '|' | '>' | '*' | '_' | '`' | '#') {
                ' '
            } else {
                character
            }
        })
        .collect();
    let mut collapsed = String::with_capacity(text.len());
    let mut in_whitespace = false;
    for character in text.chars() {
        if python_isspace(character) {
            if !in_whitespace {
                collapsed.push(' ');
            }
            in_whitespace = true;
        } else {
            collapsed.push(character);
            in_whitespace = false;
        }
    }
    strip_chars(&collapsed, " .:;—-").to_string()
}

/// `^\s*(?:\d+\.|[-*]|\|)\s*` — one leading rule marker.
fn strip_rule_prefix(text: &str) -> String {
    let mut index = skip_whitespace(text, 0);
    let bytes = text.as_bytes();
    let mut digits = index;
    while digits < bytes.len() && bytes[digits].is_ascii_digit() {
        digits += 1;
    }
    if digits > index && bytes.get(digits) == Some(&b'.') {
        index = skip_whitespace(text, digits + 1);
    } else if matches!(bytes.get(index), Some(b'-' | b'*' | b'|')) {
        index = skip_whitespace(text, index + 1);
    }
    text[index..].to_string()
}

/// Python `RULE_ENFORCER_SUFFIX.sub("", text)`.
fn remove_rule_enforcer_suffix(text: &str) -> String {
    for (dash_index, character) in text.char_indices() {
        if !matches!(character, '-' | '—' | '–') {
            continue;
        }
        let mut index = dash_index + character.len_utf8();
        if text[index..].starts_with('-') {
            index += 1;
        }
        index = skip_whitespace(text, index);
        for tier in TIER_WORDS {
            if let Some(tier_end) = starts_with_ignore_ascii_case(text, index, tier) {
                let after = skip_whitespace(text, tier_end);
                if text[after..].starts_with(':') {
                    return text[..dash_index].to_string();
                }
            }
        }
    }
    text.to_string()
}

/// Python `RULE_ENFORCED_BY.sub("", text)`.
fn remove_enforced_by(text: &str) -> String {
    let lower = text.to_lowercase();
    let Some(needle) = lower.find("enforced by") else {
        return text.to_string();
    };
    let colon = skip_whitespace(text, needle + "enforced by".len());
    if !text[colon..].starts_with(':') {
        return text.to_string();
    }
    let mut start = needle;
    while start > 0 {
        let previous = text[..start].chars().next_back().unwrap_or(' ');
        if python_isspace(previous) {
            start -= previous.len_utf8();
        } else {
            break;
        }
    }
    if let Some(previous) = text[..start].chars().next_back() {
        if matches!(previous, '-' | '—' | '–') {
            start -= previous.len_utf8();
            if previous == '-' {
                if let Some(second) = text[..start].chars().next_back() {
                    if second == '-' {
                        start -= second.len_utf8();
                    }
                }
            }
        }
    }
    text[..start].to_string()
}

/// Python `RULE_ID_TEXT.sub("", text)`: `\b[A-Z]{1,4}-\d{2}\b`.
pub(crate) fn remove_rule_ids(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let byte_offsets: Vec<usize> = characters
        .iter()
        .scan(0, |offset, character| {
            let current = *offset;
            *offset += character.len_utf8();
            Some(current)
        })
        .collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < characters.len() {
        if boundary_before(text, byte_offsets[index]) {
            let mut letters = index;
            while letters < characters.len()
                && characters[letters].is_ascii_uppercase()
                && letters - index < 4
            {
                letters += 1;
            }
            if letters > index
                && characters.get(letters) == Some(&'-')
                && characters
                    .get(letters + 1)
                    .is_some_and(char::is_ascii_digit)
                && characters
                    .get(letters + 2)
                    .is_some_and(char::is_ascii_digit)
            {
                let after = letters + 3;
                if boundary_after(text, byte_offsets.get(after).copied().unwrap_or(text.len())) {
                    index = after;
                    continue;
                }
            }
        }
        out.push(characters[index]);
        index += 1;
    }
    out
}

/// Python `RULE_ID.findall(text)`.
pub(crate) fn rule_ids(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut ids = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if !text.is_char_boundary(index) {
            index += 1;
            continue;
        }
        let mut start = None;
        if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'*') {
            start = Some(index + 2);
        } else if bytes[index] == b'|' {
            let mut after = index + 1;
            while after < bytes.len()
                && text.is_char_boundary(after)
                && python_isspace(text[after..].chars().next().unwrap_or(' '))
            {
                after += 1;
            }
            if bytes.get(after) == Some(&b'`') {
                start = Some(after + 1);
            }
        }
        if let Some(start) = start {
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
            {
                let after = letters + 3;
                let suffix = if text.get(after..).is_some_and(|rest| rest.starts_with("**")) {
                    Some(after + 2)
                } else if bytes.get(after) == Some(&b'`') {
                    Some(after + 1)
                } else {
                    None
                };
                if let Some(end) = suffix {
                    ids.push(text[start..after].to_string());
                    index = end;
                    continue;
                }
            }
        }
        index += 1;
    }
    ids
}

/// Python `REQ_ID.findall(text)`.
pub(crate) fn requirement_ids(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut ids = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'R'
            && bytes.get(index + 1) == Some(&b'-')
            && boundary_before(text, index)
        {
            let after = index + 2;
            let mut length = 0;
            if bytes.get(after).is_some_and(u8::is_ascii_digit)
                && bytes.get(after + 1).is_some_and(u8::is_ascii_digit)
                && bytes.get(after + 2) == Some(&b'-')
                && bytes.get(after + 3).is_some_and(u8::is_ascii_digit)
                && bytes.get(after + 4).is_some_and(u8::is_ascii_digit)
                && bytes.get(after + 5).is_some_and(u8::is_ascii_digit)
            {
                length = 6;
            } else {
                let mut digits = 0;
                while digits < 4 && bytes.get(after + digits).is_some_and(u8::is_ascii_digit) {
                    digits += 1;
                }
                if digits >= 3 {
                    length = digits;
                }
            }
            if length > 0 {
                let end = after + length;
                if boundary_after(text, end) {
                    ids.push(text[index..end].to_string());
                    index = end;
                    continue;
                }
            }
        }
        index += 1;
    }
    ids
}

/// Python `LEDGER_DATE.findall(line)`.
pub(crate) fn ledger_dates(line: &str) -> Vec<String> {
    let bytes = line.as_bytes();
    let mut dates = Vec::new();
    let mut index = 0;
    while index + 10 <= bytes.len() {
        if !line.is_char_boundary(index) {
            index += 1;
            continue;
        }
        if bytes[index].is_ascii_digit()
            && boundary_before(line, index)
            && bytes[index..index + 4].iter().all(u8::is_ascii_digit)
            && bytes[index + 4] == b'-'
            && bytes[index + 5].is_ascii_digit()
            && bytes[index + 6].is_ascii_digit()
            && bytes[index + 7] == b'-'
            && bytes[index + 8].is_ascii_digit()
            && bytes[index + 9].is_ascii_digit()
            && boundary_after(line, index + 10)
        {
            dates.push(line[index..index + 10].to_string());
            index += 10;
            continue;
        }
        index += 1;
    }
    dates
}

/// Python `RECEIPT_NAME.match(name)`.
pub(crate) fn is_receipt_name(name: &str) -> bool {
    let Some(body) = name.strip_suffix(".md") else {
        return false;
    };
    let characters: Vec<char> = body.chars().collect();
    let mut index = 0;
    for digits in [4, 2, 2] {
        for _ in 0..digits {
            if !characters
                .get(index)
                .is_some_and(|character| character.is_ascii_digit())
            {
                return false;
            }
            index += 1;
        }
        if digits != 2 || index < characters.len() {
            if characters.get(index) != Some(&'-') {
                return false;
            }
            index += 1;
        }
    }
    let mut segments = 0;
    loop {
        let start = index;
        while characters
            .get(index)
            .is_some_and(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
        {
            index += 1;
        }
        if index == start {
            return false;
        }
        segments += 1;
        if characters.get(index) == Some(&'-') {
            index += 1;
            continue;
        }
        break;
    }
    index == characters.len() && segments >= 1
}

/// Python `VERIFIED_VALUE.match(value)` → the captured date.
pub(crate) fn verified_value(value: &str) -> Option<String> {
    let characters: Vec<char> = value.chars().collect();
    let mut hex = 0;
    while hex < characters.len() && hex < 40 && characters[hex].is_ascii_hexdigit() {
        hex += 1;
    }
    if !(7..=40).contains(&hex) {
        return None;
    }
    let mut index = hex;
    let whitespace_start = index;
    while characters.get(index).copied().is_some_and(python_isspace) {
        index += 1;
    }
    if index == whitespace_start {
        return None;
    }
    let date: String = characters[index..].iter().collect();
    if date.len() == 10 && is_date_text(&date) {
        Some(date)
    } else {
        None
    }
}

pub(crate) fn is_date_text(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5].is_ascii_digit()
        && bytes[6].is_ascii_digit()
        && bytes[7] == b'-'
        && bytes[8].is_ascii_digit()
        && bytes[9].is_ascii_digit()
}

/// Python `GENERATED_COMMENT.match(text)` → the captured comment body.
pub(crate) fn generated_comment(text: &str) -> Option<&str> {
    let mut index = skip_whitespace(text, 0);
    if !text[index..].starts_with("<!--") {
        return None;
    }
    index += 4;
    index = skip_whitespace(text, index);
    let after = starts_with_ignore_ascii_case(text, index, "generated")?;
    let whitespace_start = after;
    index = skip_whitespace(text, after);
    if index == whitespace_start {
        return None;
    }
    let after = starts_with_ignore_ascii_case(text, index, "by")?;
    if !boundary_after(text, after) {
        return None;
    }
    let capture_start = after;
    let gt = text[capture_start..].find('>')? + capture_start;
    if gt >= capture_start + 2 && text.as_bytes()[gt - 2] == b'-' && text.as_bytes()[gt - 1] == b'-'
    {
        return Some(&text[capture_start..gt - 2]);
    }
    None
}

/// Python `generated_marker(text)`.
pub(crate) fn generated_marker(text: &str) -> bool {
    if let Some(fields) = front_matter(text) {
        if field(&fields, "generated_by").is_some_and(|value| !py_strip(value).is_empty()) {
            return true;
        }
    }
    generated_comment(text).is_some()
}

/// Python `generated_command(text)`.
pub(crate) fn generated_command(text: &str) -> String {
    if let Some(fields) = front_matter(text) {
        if let Some(value) = field(&fields, "generated_by") {
            if !py_strip(value).is_empty() {
                return strip_chars(py_strip(value), "`").to_string();
            }
        }
    }
    let Some(comment) = generated_comment(text) else {
        return String::new();
    };
    match first_code_span(comment) {
        Some(command) => py_strip(command).to_string(),
        None => String::new(),
    }
}

// --------------------------------------------------------------------------- secrets

/// Python `SECRET_NAMES.search(path)`.
pub(crate) fn secret_name(path: &str) -> bool {
    let lower = path.to_lowercase();
    let segment_start = |haystack: &str, index: usize| {
        index == 0 || haystack.as_bytes().get(index - 1) == Some(&b'/')
    };
    // `.env$` and `.env.(?!example|sample|template|dist|default)`.
    let mut search = 0;
    while let Some(offset) = lower[search..].find(".env") {
        let absolute = search + offset;
        if segment_start(&lower, absolute) {
            let rest = &lower[absolute + 4..];
            if rest.is_empty() {
                return true;
            }
            if let Some(after) = rest.strip_prefix('.') {
                let exempt = ["example", "sample", "template", "dist", "default"]
                    .iter()
                    .any(|prefix| after.starts_with(prefix));
                if !exempt {
                    return true;
                }
            }
        }
        search = absolute + 1;
    }
    // `(^|/)(key\.properties|id_rsa|id_ed25519|keystore)$`.
    for name in ["key.properties", "id_rsa", "id_ed25519", "keystore"] {
        if let Some(start) = lower.len().checked_sub(name.len()) {
            if lower.ends_with(name) && segment_start(&lower, start) {
                return true;
            }
        }
    }
    // `.*\.(jks|keystore|p12|pfx|mobileprovision)$`.
    for suffix in [".jks", ".keystore", ".p12", ".pfx", ".mobileprovision"] {
        if lower.ends_with(suffix) {
            return true;
        }
    }
    // `(^|/)(credentials\.json|service[-_]account.*\.json)$`.
    if lower.ends_with("credentials.json") {
        let start = lower.len() - "credentials.json".len();
        if segment_start(&lower, start) {
            return true;
        }
    }
    if lower.ends_with(".json") {
        let mut search = 0;
        while let Some(offset) = lower[search..].find("service") {
            let absolute = search + offset;
            if segment_start(&lower, absolute) {
                let rest = &lower[absolute + "service".len()..];
                if rest.starts_with("-account") || rest.starts_with("_account") {
                    return true;
                }
            }
            search = absolute + 1;
        }
    }
    false
}

/// Python `SECRET_WARN.search(path)`.
pub(crate) fn secret_warn(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.ends_with(".pem") || lower.ends_with(".key")
}

/// Python `re.search(r"(?i)(^|/)(fixtures|testdata|test-data|certs|tests?)/", path)`.
pub(crate) fn in_test_tree(path: &str) -> bool {
    let lower = path.to_lowercase();
    for folder in [
        "fixtures",
        "testdata",
        "test-data",
        "certs",
        "test",
        "tests",
    ] {
        let needle = format!("/{folder}/");
        let at_start = format!("{folder}/");
        if lower.contains(&needle) || lower.starts_with(&at_start) {
            return true;
        }
    }
    false
}

// --------------------------------------------------------------------------- command scanners

/// Python `PM_SCRIPT.findall(span)`: package-script names after npm/pnpm/yarn.
pub(crate) fn package_script_mentions(span: &str) -> Vec<String> {
    let mut names = Vec::new();
    let bytes = span.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if !span.is_char_boundary(index) {
            index += 1;
            continue;
        }
        let mut tool_length = 0;
        for tool in ["npm", "pnpm", "yarn"] {
            if span[index..].starts_with(tool)
                && boundary_before(span, index)
                && span[index + tool.len()..]
                    .chars()
                    .next()
                    .is_some_and(python_isspace)
            {
                tool_length = tool.len();
                break;
            }
        }
        if tool_length == 0 {
            index += 1;
            continue;
        }
        let mut cursor = index + tool_length;
        let whitespace_start = cursor;
        cursor = skip_whitespace(span, cursor);
        if cursor == whitespace_start {
            index += 1;
            continue;
        }
        if span[cursor..].starts_with("run") {
            let after_run = cursor + 3;
            let whitespace_end = skip_whitespace(span, after_run);
            if whitespace_end > after_run {
                cursor = whitespace_end;
            }
        }
        let name_start = cursor;
        while cursor < bytes.len()
            && (bytes[cursor].is_ascii_alphanumeric()
                || matches!(bytes[cursor], b':' | b'_' | b'.' | b'/' | b'-'))
        {
            cursor += 1;
        }
        if cursor > name_start {
            names.push(span[name_start..cursor].to_string());
            index = cursor;
        } else {
            index += 1;
        }
    }
    names
}

/// Python `MAKE_TARGET.findall(span)` / `JUST_RECIPE.findall(span)`.
fn literal_mentions(span: &str, tool: &str) -> Vec<String> {
    let bytes = span.as_bytes();
    let mut names = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if !span.is_char_boundary(index) {
            index += 1;
            continue;
        }
        let at_start = index == 0;
        let preceded = index > 0 && python_isspace(bytes[index - 1] as char);
        if !(at_start || preceded) || !span[index..].starts_with(tool) {
            index += 1;
            continue;
        }
        let mut cursor = index + tool.len();
        let whitespace_start = cursor;
        cursor = skip_whitespace(span, cursor);
        if cursor == whitespace_start {
            index += 1;
            continue;
        }
        let name_start = cursor;
        while cursor < bytes.len()
            && (bytes[cursor].is_ascii_alphanumeric()
                || matches!(bytes[cursor], b'_' | b'.' | b'-'))
        {
            cursor += 1;
        }
        if cursor > name_start {
            names.push(span[name_start..cursor].to_string());
            index = cursor;
        } else {
            index += 1;
        }
    }
    names
}

pub(crate) fn make_target_mentions(span: &str) -> Vec<String> {
    literal_mentions(span, "make")
}

pub(crate) fn just_recipe_mentions(span: &str) -> Vec<String> {
    literal_mentions(span, "just")
}

/// Python `lane_runs`' whole-command match: `(?<![A-Za-z0-9_:.-])command(?![A-Za-z0-9_:.-])`.
pub(crate) fn contains_whole_command(text: &str, command: &str) -> bool {
    let mut search = 0;
    while let Some(offset) = text[search..].find(command) {
        let absolute = search + offset;
        let after = absolute + command.len();
        let before_ok = absolute == 0
            || !is_command_character(text[..absolute].chars().next_back().unwrap_or(' '));
        let after_ok = after == text.len()
            || !is_command_character(text[after..].chars().next().unwrap_or(' '));
        if before_ok && after_ok {
            return true;
        }
        search = absolute + 1;
    }
    false
}

fn is_command_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '_' | ':' | '.' | '-')
}

// --------------------------------------------------------------------------- misc helpers

/// Python `int()` for a JSON config value (the values real `.crafty.json` files carry).
pub(crate) fn py_int(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Bool(boolean) => Some(i64::from(*boolean)),
        serde_json::Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                Some(integer)
            } else {
                number.as_f64().map(|float| float as i64)
            }
        }
        serde_json::Value::String(text) => python_strip(text).parse::<i64>().ok(),
        _ => None,
    }
}

/// Python truthiness for a JSON value (the `or` fallbacks in the checker).
pub(crate) fn truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(boolean) => *boolean,
        serde_json::Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
        serde_json::Value::String(text) => !text.is_empty(),
        serde_json::Value::Array(items) => !items.is_empty(),
        serde_json::Value::Object(map) => !map.is_empty(),
    }
}

pub(crate) fn truthy_opt(value: Option<&serde_json::Value>) -> bool {
    value.is_some_and(truthy)
}

/// Python `str(value)` for a JSON config value.
pub(crate) fn py_str_value(value: &serde_json::Value) -> String {
    crate::pyjson::py_str(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_matches_python_boundaries() {
        assert_eq!(python_splitlines("a\nb"), vec!["a", "b"]);
        assert_eq!(python_splitlines("a\n"), vec!["a"]);
        assert_eq!(python_splitlines("a\r\nb\r"), vec!["a", "b"]);
        assert_eq!(python_splitlines(""), Vec::<&str>::new());
        assert_eq!(python_splitlines("a\u{2028}b"), vec!["a", "b"]);
    }

    #[test]
    fn normpath_matches_posixpath() {
        assert_eq!(normpath(""), ".");
        assert_eq!(normpath("a/../b"), "b");
        assert_eq!(normpath("./x"), "x");
        assert_eq!(normpath("../x"), "../x");
        assert_eq!(normpath("/a//b/"), "/a/b");
        assert_eq!(normpath("//a/b"), "//a/b");
        assert_eq!(normpath("///a"), "/a");
        assert_eq!(normpath("."), ".");
        assert_eq!(normpath("a/.."), ".");
        assert_eq!(normpath("../../a"), "../../a");
    }

    #[test]
    fn code_spans_and_links_match_python() {
        assert_eq!(code_spans("run `npm run lint` now"), vec!["npm run lint"]);
        assert_eq!(code_spans("`` `x`"), vec![" "]);
        assert_eq!(code_spans("a `b\nc`"), Vec::<&str>::new());
        assert_eq!(
            markdown_links("[x](a/b.md) and [y](c)"),
            vec!["a/b.md", "c"]
        );
        assert_eq!(markdown_links("[x](a b)"), Vec::<String>::new());
        assert_eq!(markdown_links("[中文](路径/说明.md)"), vec!["路径/说明.md"]);
    }

    #[test]
    fn front_matter_matches_python() {
        let fields = front_matter(
            "---\nname: demo\ndescription: \"Use when x.\"\nstatus: 'current'\n---\nbody\n",
        )
        .expect("front matter");
        assert_eq!(field(&fields, "name"), Some("demo"));
        assert_eq!(field(&fields, "description"), Some("Use when x."));
        assert_eq!(field(&fields, "status"), Some("current"));
        assert!(front_matter("---\nnever closed").is_none());
        assert!(front_matter("# no front matter").is_none());
    }

    #[test]
    fn hard_rules_and_rows_match_python() {
        let text = "# t\n\n## Hard rules (what enforces each)\n1. Never skip — check: `npm run lint`\n- bullet\n\n## Next\n1. not a rule\n";
        assert_eq!(
            hard_rules(text),
            vec!["1. Never skip — check: `npm run lint`", "- bullet"]
        );
        let table = "## Hard rules\n\n| # | Rule | Enforcer |\n|---|---|---|\n| 1 | Never skip | `npm run lint` |\n| 2 | Owner | review |\n";
        let rows = hard_rule_rows(table);
        assert_eq!(
            rows[0],
            ("Never skip".to_string(), "`npm run lint`".to_string())
        );
        assert_eq!(rows[1], ("Owner".to_string(), "review".to_string()));
    }

    #[test]
    fn rule_normalization_matches_python() {
        assert_eq!(
            normalize_rule_text("1. Never skip a test to go green. — check: `npm run lint`"),
            "Never skip a test to go green"
        );
        assert_eq!(
            normalize_rule_text("- **TS-01** strict types — Enforced by: check"),
            "strict types"
        );
        assert_eq!(rule_ids("- **TS-01** strict"), vec!["TS-01"]);
        assert_eq!(rule_ids("| `X-02` | x |"), vec!["X-02"]);
    }

    #[test]
    fn headings_and_authority_match_python() {
        let text = "# t\n\n## 权威顺序\n\n1. `decisions/`\n2. `docs/reference/` 永不优先；与本目录冲突时它已经过期\n\n## Next\n";
        let (start, end) = authority_heading(text).expect("authority heading");
        assert_eq!(&text[start..end], "## 权威顺序");
        let section = section_after_heading(text, end);
        assert!(reference_never_wins(section));
        assert!(!reference_never_wins("nothing here"));
        assert!(reference_never_wins("never outranks"));
        assert!(reference_never_wins("不优先"));
    }

    #[test]
    fn constraint_prose_matches_python() {
        assert!(constraint_prose("Agents must never change the schema."));
        assert!(constraint_prose("- Agents are required to run the tests."));
        assert!(!constraint_prose(
            "We chose the integer form because it is exact."
        ));
        assert!(constraint_prose("实现者必须运行测试。"));
        assert!(!constraint_prose("agents worked on it"));
    }

    #[test]
    fn secret_name_matches_python() {
        assert!(secret_name(".env"));
        assert!(secret_name("a/.env"));
        assert!(secret_name(".env.local"));
        assert!(!secret_name(".env.example"));
        assert!(!secret_name(".env.sample"));
        assert!(secret_name("android/key.properties"));
        assert!(!secret_name("docs/monkey.properties"));
        assert!(secret_name("keys/id_rsa"));
        assert!(secret_name("a/b/credentials.json"));
        assert!(!secret_name("a/mycredentials.json"));
        assert!(!secret_name("certs/server.pem"));
        assert!(secret_warn("certs/server.pem"));
        assert!(secret_warn("a.key"));
        assert!(in_test_tree("test/fixtures/imap-test-ca.pem"));
        assert!(in_test_tree("x/tests/ca.pem"));
        assert!(!in_test_tree("src/ca.pem"));
    }

    #[test]
    fn generated_markers_match_python() {
        assert_eq!(
            generated_comment("<!-- generated by `python3 tools/gen.py`; do not edit. -->\n"),
            Some(" `python3 tools/gen.py`; do not edit. ")
        );
        assert_eq!(
            generated_command("<!-- generated by `python3 tools/gen.py`; do not edit. -->\n"),
            "python3 tools/gen.py"
        );
        assert!(generated_marker("---\ngenerated_by: make docs\n---\n# x\n"));
        assert!(!generated_marker("# plain\n"));
    }

    #[test]
    fn package_and_target_mentions_match_python() {
        assert_eq!(package_script_mentions("npm run lint"), vec!["lint"]);
        assert_eq!(package_script_mentions("pnpm test"), vec!["test"]);
        assert_eq!(package_script_mentions("npm run lint:ci"), vec!["lint:ci"]);
        assert_eq!(make_target_mentions("make test"), vec!["test"]);
        assert_eq!(just_recipe_mentions("just lint"), vec!["lint"]);
        assert!(contains_whole_command(
            "run npm run lint now",
            "npm run lint"
        ));
        assert!(!contains_whole_command("npm run lint:ci", "npm run lint"));
    }

    #[test]
    fn verified_value_and_receipts_match_python() {
        assert_eq!(
            verified_value("abc1234 2026-01-01"),
            Some("2026-01-01".to_string())
        );
        assert_eq!(verified_value("not-a-sha"), None);
        assert_eq!(
            verified_value("ABC1234 2026-01-01"),
            Some("2026-01-01".to_string())
        );
        assert!(is_receipt_name("2026-01-01-demo-check.md"));
        assert!(is_receipt_name("2026-01-01-a-b.md"));
        assert!(!is_receipt_name("bad-name.md"));
        assert!(!is_receipt_name("2026-01-01-UPPER.md"));
        assert!(!is_receipt_name("2026-01-01-.md"));
    }

    #[test]
    fn requirement_ids_match_python() {
        assert_eq!(
            requirement_ids("R-0001 R-042 R-01-001"),
            vec!["R-0001", "R-042", "R-01-001"]
        );
        assert!(requirement_ids("XR-0001").is_empty());
        assert_eq!(requirement_ids("see R-1234."), vec!["R-1234"]);
    }

    #[test]
    fn owner_action_and_router_rows_match_python() {
        assert!(owner_action_line("OWNER ACTION: configure"));
        assert!(owner_action_line("- x OWNER ACTION: configure"));
        assert!(!owner_action_line("DOWNER ACTION: x"));
        assert!(router_row("  | a | b |"));
        assert!(!router_row("text | a |"));
        assert_eq!(
            readme_skill_links("| [`demo`](demo/SKILL.md) | when |"),
            vec!["demo"]
        );
        assert_eq!(
            readme_skill_cell("| demo-architecture | x |"),
            Some("demo-architecture".to_string())
        );
        assert_eq!(
            readme_skill_cell("| `demo` | x |"),
            Some("demo".to_string())
        );
    }
}
