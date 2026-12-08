//! Deterministic image-input hash, shared by `/crafty` and `.gitea/workflows/agent-image.yml`.
//!
//! Canonical algorithm (documented in `ci/crafty-runner-image/README.md`):
//! walk each input directory recursively, skip `.git/`, `target/`, `__pycache__/` and
//! `.crafty-base/`, sort entries by `(extra label, relative path)`, then sha256 over every entry
//! in order: `[label || 0x00] || path || 0x00 || len as u64 little-endian || content`, lowercase
//! hex. The primary root has an empty label; each `--extra` root gets `extra0`, `extra1`, … in
//! flag order. Any change to a file, a path or the file set changes the hash; the tag is immutable.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

pub const SKIPPED_DIRS: [&str; 4] = [".git", "target", "__pycache__", ".crafty-base"];

fn is_skipped_dir(name: &str) -> bool {
    SKIPPED_DIRS.contains(&name)
}

fn walk(root: &Path, directory: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries = fs::read_dir(directory)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            let name = entry.file_name();
            if is_skipped_dir(&name.to_string_lossy()) {
                continue;
            }
            walk(root, &path, files)?;
        } else if file_type.is_file() {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| io::Error::other("file escaped its root"))?;
            files.push(relative.to_path_buf());
        }
    }
    Ok(())
}

/// Every regular file under `root`, sorted by relative path (bytewise, matching the README).
pub fn collect_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    files.sort();
    Ok(files)
}

/// Result of hashing the image inputs: the hex digest and how many files entered it.
#[derive(Debug, PartialEq, Eq)]
pub struct ImageHash {
    pub hash: String,
    pub files: usize,
}

/// Hash the image inputs under `root` plus optional extra roots with the canonical algorithm.
/// Entries sort by `(label, relative path bytes)`, matching the README's comparator.
pub fn image_hash(root: &Path, extras: &[PathBuf]) -> io::Result<ImageHash> {
    let mut entries: Vec<(String, Vec<u8>, PathBuf)> = Vec::new();
    for relative in collect_files(root)? {
        let key = relative.as_os_str().as_encoded_bytes().to_vec();
        entries.push((String::new(), key, root.join(relative)));
    }
    for (index, extra) in extras.iter().enumerate() {
        let label = format!("extra{index}");
        for relative in collect_files(extra)? {
            let key = relative.as_os_str().as_encoded_bytes().to_vec();
            entries.push((label.clone(), key, extra.join(relative)));
        }
    }
    entries.sort_by(|left, right| (&left.0, &left.1).cmp(&(&right.0, &right.1)));
    let files = entries.len();
    let mut hasher = Sha256::new();
    for (label, relative, full) in entries {
        if !label.is_empty() {
            hasher.update(label.as_bytes());
            hasher.update([0u8]);
        }
        hasher.update(&relative);
        hasher.update([0u8]);
        let content = fs::read(full)?;
        hasher.update((content.len() as u64).to_le_bytes());
        hasher.update(&content);
    }
    Ok(ImageHash {
        hash: format!("{:x}", hasher.finalize()),
        files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn fixture() -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("crafty-image-hash-{unique}"));
        fs::create_dir_all(root.join("nested")).expect("create fixture");
        root
    }

    #[test]
    fn hash_is_stable_and_order_independent() {
        let root = fixture();
        fs::write(root.join("b.txt"), "world\n").expect("write b");
        fs::write(root.join("a.txt"), "hello\n").expect("write a");
        fs::write(root.join("nested/c.txt"), "nested\n").expect("write c");
        let first = image_hash(&root, &[]).expect("hash").hash;
        fs::remove_file(root.join("a.txt")).expect("remove");
        fs::write(root.join("a.txt"), "hello\n").expect("rewrite");
        assert_eq!(first, image_hash(&root, &[]).expect("hash again").hash);
        assert_eq!(first.len(), 64);
        assert_eq!(image_hash(&root, &[]).expect("count").files, 3);
        assert_eq!(
            first,
            "cff20afed464ea5b44af88823ddf0d54b83c15d0f99da47c9012560ffa7892fd"
        );
    }

    #[test]
    fn hash_skips_runtime_directories() {
        let root = fixture();
        fs::write(root.join("kept.txt"), "kept\n").expect("write");
        fs::create_dir_all(root.join("target")).expect("mkdir target");
        fs::write(root.join("target/junk"), "junk\n").expect("write junk");
        let before = image_hash(&root, &[]).expect("hash").hash;
        fs::write(root.join("target/junk"), "changed\n").expect("rewrite junk");
        assert_eq!(before, image_hash(&root, &[]).expect("hash").hash);
    }

    #[test]
    fn extra_roots_are_part_of_the_hash() {
        let primary = fixture();
        let extra = fixture();
        fs::write(primary.join("image.txt"), "image\n").expect("write primary");
        fs::write(extra.join("crate.txt"), "crate\n").expect("write extra");
        let without = image_hash(&primary, &[]).expect("hash").hash;
        let one = image_hash(&primary, std::slice::from_ref(&extra))
            .expect("hash")
            .hash;
        assert_ne!(without, one);
        fs::write(extra.join("crate.txt"), "crate changed\n").expect("rewrite extra");
        assert_ne!(
            one,
            image_hash(&primary, std::slice::from_ref(&extra))
                .expect("hash")
                .hash
        );
    }
}
