//! Version readers for `crafty version`.
//!
//! The crate version comes from Cargo; the skill version is `metadata.version` in the skill's
//! `SKILL.md` front matter. A missing skill version is an error, never a fabricated value.

use std::fs;
use std::path::Path;

pub fn crate_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Read `metadata.version: "x.y.z"` (or unquoted) from a `SKILL.md` front-matter block.
pub fn skill_version(skill_dir: &Path) -> Result<String, String> {
    let path = skill_dir.join("SKILL.md");
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let front_matter = match text.strip_prefix("---") {
        Some(rest) => match rest.find("\n---") {
            Some(end) => &rest[..end],
            None => return Err("SKILL.md front matter is not closed".to_string()),
        },
        None => return Err("SKILL.md has no front matter".to_string()),
    };
    let mut in_metadata = false;
    for line in front_matter.lines() {
        let trimmed = line.trim_end();
        if trimmed == "metadata:" {
            in_metadata = true;
            continue;
        }
        if !in_metadata {
            continue;
        }
        if !trimmed.starts_with(' ') && !trimmed.is_empty() {
            in_metadata = false;
            continue;
        }
        if let Some(value) = trimmed.trim_start().strip_prefix("version:") {
            let value = value.trim().trim_matches('"').trim_matches('\'').trim();
            if value.is_empty() || value == "{{version}}" {
                return Err("SKILL.md metadata.version is empty or still a placeholder".to_string());
            }
            return Ok(value.to_string());
        }
    }
    Err("SKILL.md has no metadata.version".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn skill_dir_with(front_matter: &str) -> std::path::PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("crafty-version-{unique}"));
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(
            dir.join("SKILL.md"),
            format!("---\n{front_matter}\n---\n# skill\n"),
        )
        .expect("write");
        dir
    }

    #[test]
    fn reads_metadata_version() {
        let dir = skill_dir_with("metadata:\n  version: \"2.24.0\"\n  origin: test");
        assert_eq!(skill_version(&dir), Ok("2.24.0".to_string()));
    }

    #[test]
    fn unquoted_version_works() {
        let dir = skill_dir_with("metadata:\n  version: 3.0.0\n");
        assert_eq!(skill_version(&dir), Ok("3.0.0".to_string()));
    }

    #[test]
    fn missing_or_placeholder_version_fails() {
        let dir = skill_dir_with("metadata:\n  origin: test");
        assert!(skill_version(&dir).is_err());
        let dir = skill_dir_with("metadata:\n  version: \"{{version}}\"");
        assert!(skill_version(&dir).is_err());
    }

    #[test]
    fn crate_version_is_three_parts() {
        assert_eq!(crate_version().split('.').count(), 3);
    }
}
