//! `crafty image-preflight` — verify that the runner image a project pins is the one the toolkit
//! expects (ADR §6: `agent_runtime.image` is the hash tag, `/etc/crafty-image.json` is the marker).
//!
//! The command:
//!
//! 1. reads `.crafty.json` and takes `agent_runtime.image` (or `--image`);
//! 2. requires the image tag to be `agent-<full input hash>` — a tag without a tag part, without the
//!    `agent-` prefix, with a truncated hash or with non-hex characters fails, because a shortened or
//!    hand-built tag can point at an image whose inputs differ from what CI hashed;
//! 3. reads the marker `/etc/crafty-image.json` out of the image with
//!    `docker run --rm <image> cat /etc/crafty-image.json` (or `--marker-file PATH` for an offline
//!    check), and requires `hash`/`rust`/`pi`/`tea`;
//! 4. requires the marker hash to equal the tag hash (a `dev` placeholder means the image was built
//!    without `IMAGE_HASH`);
//! 5. requires the image Rust to satisfy the toolkit crate's `rust-version` (MSRV) from
//!    `tools/crafty/Cargo.toml`, and, when it can run the image, that `rustc`/`cargo`/`pi`/`tea`
//!    resolve and that the toolchain versions agree with the marker.
//!
//! Exit codes: `0` the image satisfies the contract, `1` it does not (rebuild or re-pin the image),
//! `2` the check cannot be made (missing config/image/marker file/docker/crate manifest). Every
//! failure prints an `owner action:` line naming the fix; nothing is written and no image is pulled
//! beyond what `docker run` itself does.
//!
//! `--marker-file` is the offline mode used by the differential harness and by CI jobs that already
//! dumped the marker; it only validates the marker content (toolchain executables are not probed) and
//! says so in the report. Divergences from a hypothetical Python baseline do not exist — this is a
//! new 3.0 command — but the marker format is fixed by `ci/crafty-runner-image/Dockerfile`, which is
//! the single writer, and the MSRV source is the shipped `tools/crafty/Cargo.toml`.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::cli::{self, emit, usage_exit, Outcome};
use crate::{EXIT_FAIL, EXIT_USAGE};

const MARKER_PATH: &str = "/etc/crafty-image.json";

const USAGE: &str = "\
usage: crafty image-preflight [--root DIR] [--config PATH] [--image REF] [--marker-file PATH]

Verify the runner image pinned in .crafty.json agent_runtime.image: the agent-<input hash> tag, the
/etc/crafty-image.json marker hash, the toolchain (rustc/cargo/pi/tea) and the toolkit crate MSRV.

options:
  --root DIR          project root holding .crafty.json and tools/crafty (default .)
  --config PATH       .crafty.json path (default <root>/.crafty.json)
  --image REF         image reference override (default agent_runtime.image)
  --marker-file PATH  read the marker from a file instead of docker (offline mode)
  -h, --help          this help
";

#[derive(Debug, Default)]
struct Args {
    root: PathBuf,
    config: Option<PathBuf>,
    image: Option<String>,
    marker_file: Option<PathBuf>,
    help: bool,
}

fn parse_arguments(arguments: &[String]) -> Result<Args, String> {
    let mut args = Args {
        root: PathBuf::from("."),
        ..Args::default()
    };
    let mut iter = arguments.iter();
    while let Some(argument) = iter.next() {
        match argument.as_str() {
            "-h" | "--help" => args.help = true,
            "--root" => {
                args.root = PathBuf::from(
                    iter.next()
                        .ok_or_else(|| "--root needs a directory".to_string())?,
                );
            }
            "--config" => {
                args.config = Some(PathBuf::from(
                    iter.next()
                        .ok_or_else(|| "--config needs a path".to_string())?,
                ));
            }
            "--image" => {
                args.image = Some(
                    iter.next()
                        .ok_or_else(|| "--image needs a reference".to_string())?
                        .clone(),
                );
            }
            "--marker-file" => {
                args.marker_file = Some(PathBuf::from(
                    iter.next()
                        .ok_or_else(|| "--marker-file needs a path".to_string())?,
                ));
            }
            other if other.starts_with("--root=") => {
                args.root = PathBuf::from(&other["--root=".len()..]);
            }
            other if other.starts_with("--config=") => {
                args.config = Some(PathBuf::from(&other["--config=".len()..]));
            }
            other if other.starts_with("--image=") => {
                args.image = Some(other["--image=".len()..].to_string());
            }
            other if other.starts_with("--marker-file=") => {
                args.marker_file = Some(PathBuf::from(&other["--marker-file=".len()..]));
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown flag for image-preflight: {other}"));
            }
            other => return Err(format!("unexpected argument for image-preflight: {other}")),
        }
    }
    Ok(args)
}

pub fn command(arguments: &[String]) -> i32 {
    match execute(arguments) {
        Ok(outcome) => emit(&outcome),
        Err(message) => usage_exit(&message),
    }
}

fn owner_side(message: &str, action: &str) -> Outcome {
    Outcome {
        exit: EXIT_USAGE,
        stdout: String::new(),
        stderr: format!("image-preflight: {message}\n  owner action: {action}\n"),
    }
}

fn violation(message: &str, action: &str) -> Outcome {
    Outcome {
        exit: EXIT_FAIL,
        stdout: String::new(),
        stderr: format!("image-preflight: {message}\n  owner action: {action}\n"),
    }
}

fn execute(arguments: &[String]) -> Result<Outcome, String> {
    let args = parse_arguments(arguments)?;
    if args.help {
        return Ok(Outcome::ok(USAGE.to_string()));
    }
    let root = std::path::absolute(&args.root).unwrap_or_else(|_| args.root.clone());
    let config_path = args
        .config
        .clone()
        .unwrap_or_else(|| root.join(".crafty.json"));
    let config = match cli::load_json(&config_path) {
        Ok(config) => config,
        Err(error) => {
            return Ok(owner_side(
                &error,
                "run from the project root (or pass --config) with the generated .crafty.json",
            ));
        }
    };
    if !config.is_object() {
        return Ok(owner_side(
            &format!("{} is not a JSON object", config_path.display()),
            "restore the generated .crafty.json",
        ));
    }
    let image = match args.image.clone() {
        Some(image) => image,
        None => cli::config_string(
            config
                .get("agent_runtime")
                .and_then(|runtime| runtime.get("image")),
        ),
    };
    if image.is_empty() {
        return Ok(owner_side(
            ".crafty.json agent_runtime.image is empty",
            "set agent_runtime.image to the runner image tag (agent-<full input hash>); /crafty does \
             this on refresh",
        ));
    }
    let expected_hash = match image_tag_hash(&image) {
        Ok(hash) => hash,
        Err((message, action)) => return Ok(violation(&message, &action)),
    };
    let marker_text = match &args.marker_file {
        Some(path) => match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) => {
                return Ok(owner_side(
                    &format!(
                        "cannot read marker file {}: {}",
                        path.display(),
                        crate::pyjson::python_os_error(&error, &path.display().to_string())
                    ),
                    "pass --marker-file pointing at a dumped /etc/crafty-image.json, or run with \
                     docker so the marker is read from the image",
                ));
            }
        },
        None => match probe_marker(&image) {
            Ok(text) => text,
            Err(outcome) => return Ok(outcome),
        },
    };
    let marker = match serde_json::from_str::<Value>(&marker_text) {
        Ok(Value::Object(marker)) => marker,
        Ok(_) => {
            return Ok(violation(
                "the marker is not a JSON object",
                "rebuild the image with ci/crafty-runner-image/Dockerfile",
            ));
        }
        Err(error) => {
            return Ok(violation(
                &format!(
                    "the marker is not valid JSON: {}",
                    crate::pyjson::python_json_error(&error, &marker_text)
                ),
                "rebuild the image with ci/crafty-runner-image/Dockerfile",
            ));
        }
    };
    let mut fields = Vec::new();
    for key in ["hash", "rust", "pi", "tea"] {
        match marker.get(key).and_then(Value::as_str) {
            Some(value) if !value.is_empty() => fields.push((key, value.to_string())),
            _ => {
                return Ok(violation(
                    &format!(
                        "the marker does not list a non-empty {key} (expected hash/rust/pi/tea)"
                    ),
                    "rebuild the image with ci/crafty-runner-image/Dockerfile",
                ));
            }
        }
    }
    let marker_hash = &fields[0].1;
    let marker_rust = &fields[1].1;
    let marker_pi = &fields[2].1;
    let marker_tea = &fields[3].1;
    if marker_hash != &expected_hash {
        let action = if marker_hash == "dev" {
            "the image was built without IMAGE_HASH; rebuild it with the agent-image workflow so \
             the marker carries the full input hash"
        } else {
            "the tag points at an image whose inputs differ (or was re-tagged); rebuild/pull the \
             image with this exact input hash"
        };
        return Ok(violation(
            &format!("marker hash {marker_hash} does not match the image tag hash {expected_hash}"),
            action,
        ));
    }
    let msrv = match read_msrv(&root) {
        Ok(msrv) => msrv,
        Err(outcome) => return Ok(outcome),
    };
    let image_rust = match parse_release_version(marker_rust) {
        Some(version) => version,
        None => {
            return Ok(violation(
                &format!("the marker rust version {marker_rust} is not a release version"),
                "rebuild the image with the Dockerfile's pinned RUST_VERSION",
            ));
        }
    };
    if image_rust < msrv {
        return Ok(violation(
            &format!(
                "the image Rust {marker_rust} is older than the toolkit MSRV {}",
                msrv_text(msrv)
            ),
            &format!(
                "rebuild the image with Rust >= {} (ci/crafty-runner-image/Dockerfile RUST_VERSION)",
                msrv_text(msrv)
            ),
        ));
    }
    let mut report = String::new();
    report.push_str(&format!("image-preflight: image={image}\n"));
    report.push_str(&format!(
        "image-preflight: marker hash={marker_hash} rust={marker_rust} pi={marker_pi} tea={marker_tea}\n"
    ));
    if args.marker_file.is_some() {
        report
            .push_str("image-preflight: marker-only mode: the image toolchain probe was skipped\n");
    } else {
        match probe_toolchain(&image) {
            Ok(versions) => {
                if let Err(outcome) =
                    check_toolchain(&versions, marker_rust, marker_pi, marker_tea, &image)
                {
                    return Ok(outcome);
                }
            }
            Err(outcome) => return Ok(outcome),
        }
    }
    report.push_str(&format!(
        "image-preflight: crate MSRV {} satisfied by image Rust {marker_rust}\n",
        msrv_text(msrv)
    ));
    report.push_str("image-preflight: passed\n");
    Ok(Outcome::ok(report))
}

// --------------------------------------------------------------------------- tag and marker checks

/// `agent-<hash>` tag of an image reference; `Err` is `(message, owner action)`.
fn image_tag_hash(image: &str) -> Result<String, (String, String)> {
    let tail = image.rsplit('/').next().unwrap_or(image);
    // `agent_runtime.image` is either the bare tag (`agent-<hash>`, the ADR's wording) or a full
    // reference (`registry/image:agent-<hash>`).
    let tag = match tail.rsplit_once(':') {
        Some((_, tag)) => tag,
        None if tail.starts_with("agent-") => tail,
        None => {
            return Err((
                format!(
                    "the image reference {image} has no tag (expected :agent-<full input hash>)"
                ),
                "pin agent_runtime.image to the published agent-<hash> tag".to_string(),
            ));
        }
    };
    let Some(hash) = tag.strip_prefix("agent-") else {
        return Err((
            format!("the image tag {tag} is not an agent-<hash> tag"),
            "pin agent_runtime.image to the published agent-<hash> tag".to_string(),
        ));
    };
    if hash.len() < 64 {
        return Err((
            format!(
                "the image tag hash {hash} is truncated ({} characters); the marker stores the \
                 full 64-character input hash and a short tag cannot be compared",
                hash.len()
            ),
            "pin the full 64-character input hash, not a shortened tag".to_string(),
        ));
    }
    if hash.len() > 64
        || !hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err((
            format!("the image tag hash {hash} is not a lowercase sha256 hex value"),
            "pin the full agent-<hash> tag published by the agent-image workflow".to_string(),
        ));
    }
    Ok(hash.to_string())
}

fn probe_marker(image: &str) -> Result<String, Outcome> {
    let command = vec![
        "docker".to_string(),
        "run".to_string(),
        "--rm".to_string(),
        image.to_string(),
        "cat".to_string(),
        MARKER_PATH.to_string(),
    ];
    let output = crate::host::run_command(&command);
    match output {
        Ok(output) if output.code == 0 => Ok(output.stdout),
        Ok(output) => Err(violation(
            &format!(
                "`docker run --rm {image} cat {MARKER_PATH}` failed: {}",
                crate::host::last_output_line(&output.stdout, &output.stderr)
                    .unwrap_or_else(|| format!("exit {}", output.code))
            ),
            "pull/build the image and re-run; the marker is written by \
             ci/crafty-runner-image/Dockerfile (or pass --marker-file for an offline check)",
        )),
        Err(error) => Err(owner_side(
            &format!(
                "cannot run docker: {}",
                match error {
                    crate::host::RunError::NotFound(program) =>
                        format!("command not found: {program}"),
                    crate::host::RunError::Spawn { program, error } =>
                        format!("cannot run {program}: {error}"),
                    crate::host::RunError::Timeout { program, seconds } =>
                        format!("command timed out after {seconds}s: {program}"),
                }
            ),
            "install docker, or pass --marker-file with a dumped /etc/crafty-image.json",
        )),
    }
}

/// `docker run --rm <image> sh -c 'rustc --version; cargo --version; pi --version; tea --version'`.
fn probe_toolchain(image: &str) -> Result<String, Outcome> {
    let script = "rustc --version; cargo --version; pi --version; tea --version";
    let command = vec![
        "docker".to_string(),
        "run".to_string(),
        "--rm".to_string(),
        image.to_string(),
        "sh".to_string(),
        "-c".to_string(),
        script.to_string(),
    ];
    match crate::host::run_command(&command) {
        Ok(output) if output.code == 0 => Ok(output.stdout),
        Ok(output) => Err(violation(
            &format!(
                "the image toolchain probe failed: {}",
                crate::host::last_output_line(&output.stdout, &output.stderr)
                    .unwrap_or_else(|| format!("exit {}", output.code))
            ),
            "rebuild the image with the Rust toolchain, pi and tea (ci/crafty-runner-image)",
        )),
        Err(error) => Err(owner_side(
            &format!("cannot run docker: {error:?}"),
            "install docker, or pass --marker-file for an offline check",
        )),
    }
}

fn check_toolchain(
    output: &str,
    marker_rust: &str,
    marker_pi: &str,
    marker_tea: &str,
    image: &str,
) -> Result<(), Outcome> {
    let lines: Vec<&str> = output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let rustc_line = lines.iter().find(|line| line.starts_with("rustc "));
    let cargo_line = lines.iter().find(|line| line.starts_with("cargo "));
    let pi_line = lines.iter().find(|line| {
        !line.starts_with("rustc ") && !line.starts_with("cargo ") && line.contains(marker_pi)
    });
    let tea_line = lines
        .iter()
        .find(|line| line.contains("tea") || line.contains(marker_tea));
    let Some(rustc_line) = rustc_line else {
        return Err(violation(
            &format!("the image does not provide rustc (probe output: {output:?})"),
            "rebuild the image with the Rust toolchain",
        ));
    };
    if cargo_line.is_none() {
        return Err(violation(
            &format!("the image does not provide cargo (probe output: {output:?})"),
            "rebuild the image with the Rust toolchain",
        ));
    }
    let rustc_version = rustc_line.split_whitespace().nth(1).unwrap_or_default();
    if rustc_version != marker_rust {
        return Err(violation(
            &format!("rustc {rustc_version} does not match the marker rust {marker_rust}"),
            &format!(
                "rebuild the image ({image}) with the Dockerfile's pinned RUST_VERSION so the \
                 marker and the toolchain agree"
            ),
        ));
    }
    if pi_line.is_none() {
        return Err(violation(
            &format!("the image does not provide pi {marker_pi} (probe output: {output:?})"),
            "rebuild the image with pi (ci/crafty-runner-image)",
        ));
    }
    if tea_line.is_none() {
        return Err(violation(
            &format!("the image does not provide tea {marker_tea} (probe output: {output:?})"),
            "rebuild the image with tea (ci/crafty-runner-image)",
        ));
    }
    Ok(())
}

/// The toolkit crate's `rust-version` from `<root>/tools/crafty/Cargo.toml`.
fn read_msrv(root: &Path) -> Result<(u64, u64, u64), Outcome> {
    let manifest = root.join("tools").join("crafty").join("Cargo.toml");
    let text = match std::fs::read_to_string(&manifest) {
        Ok(text) => text,
        Err(error) => {
            return Err(owner_side(
                &format!(
                    "cannot read the toolkit manifest {}: {}",
                    manifest.display(),
                    crate::pyjson::python_os_error(&error, &manifest.display().to_string())
                ),
                "run from the project root with the shipped tools/crafty/ crate, or refresh /crafty",
            ));
        }
    };
    let Some(version) = manifest_rust_version(&text) else {
        return Err(owner_side(
            &format!(
                "the toolkit manifest {} has no rust-version (MSRV)",
                manifest.display()
            ),
            "restore the shipped tools/crafty/Cargo.toml (refresh /crafty)",
        ));
    };
    match parse_release_version(&version) {
        Some(parsed) => Ok(parsed),
        None => Err(owner_side(
            &format!("the toolkit manifest rust-version {version} is not a release version"),
            "restore the shipped tools/crafty/Cargo.toml (refresh /crafty)",
        )),
    }
}

/// The bare `rust-version = "1.85"` line of a Cargo manifest (section-aware enough: takes the first
/// match; the shipped manifest has exactly one).
fn manifest_rust_version(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("rust-version") else {
            continue;
        };
        let Some((_, value)) = rest.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').trim_matches('\'');
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

/// Strict release-version prefix `major.minor[.patch]`; returns `(major, minor, patch)`.
fn parse_release_version(text: &str) -> Option<(u64, u64, u64)> {
    let token = text.split_whitespace().next().unwrap_or("");
    let core = token.split(['-', '+']).next().unwrap_or(token);
    let mut parts = core.split('.');
    let mut numbers = Vec::new();
    for _ in 0..3 {
        let Some(piece) = parts.next() else {
            break;
        };
        if piece.is_empty() || !piece.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        numbers.push(piece.parse::<u64>().ok()?);
    }
    match numbers.len() {
        2 => Some((numbers[0], numbers[1], 0)),
        3 => Some((numbers[0], numbers[1], numbers[2])),
        _ => None,
    }
}

fn msrv_text(msrv: (u64, u64, u64)) -> String {
    format!("{}.{}", msrv.0, msrv.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_tag_hash_validates_the_full_value() {
        let hash = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(image_tag_hash(&format!("agent-{hash}")).unwrap(), hash);
        assert_eq!(
            image_tag_hash(&format!(
                "gitea.host/public/crafty-runner-image:agent-{hash}"
            ))
            .unwrap(),
            hash
        );
        let error = image_tag_hash("crafty-runner-image").unwrap_err();
        assert!(error.0.contains("has no tag"));
        let error = image_tag_hash("image:latest").unwrap_err();
        assert!(error.0.contains("not an agent-<hash> tag"));
        let error = image_tag_hash("image:agent-0123456789abcdef").unwrap_err();
        assert!(error.0.contains("truncated"));
        let error = image_tag_hash(&format!("image:agent-{}", hash.to_uppercase())).unwrap_err();
        assert!(error.0.contains("lowercase sha256"));
        let error = image_tag_hash(&format!("image:agent-{}x", hash)).unwrap_err();
        assert!(error.0.contains("lowercase sha256"));
    }

    #[test]
    fn release_versions_parse_strictly() {
        assert_eq!(parse_release_version("1.97.1"), Some((1, 97, 1)));
        assert_eq!(parse_release_version("1.85"), Some((1, 85, 0)));
        assert_eq!(
            parse_release_version("1.97.1 (8bab26f 2026-07-14)"),
            Some((1, 97, 1))
        );
        assert_eq!(parse_release_version("dev"), None);
        assert_eq!(parse_release_version(""), None);
        assert_eq!(parse_release_version("29"), None);
        assert_eq!(parse_release_version("1.x"), None);
        assert!((1, 97, 1) >= (1, 85, 0));
        assert!(!((1, 84, 9) >= (1, 85, 0)));
    }

    #[test]
    fn manifest_rust_version_reads_the_msrv() {
        let manifest =
            "[package]\nname = \"crafty-tools\"\nrust-version = \"1.85\"\nedition = \"2021\"\n";
        assert_eq!(manifest_rust_version(manifest).as_deref(), Some("1.85"));
        assert_eq!(manifest_rust_version("[package]\nname = \"x\"\n"), None);
        assert_eq!(
            manifest_rust_version("rust-version = '1.90.0.1'").as_deref(),
            Some("1.90.0.1")
        );
    }

    #[test]
    fn toolchain_check_requires_all_four_tools() {
        let output = "rustc 1.97.1 (8bab26f 2026-07-14)\ncargo 1.97.1 (c980f4866 2026-06-30)\n1.7.0\nVersion: 0.14.1\tgolang: 1.26.3\n";
        assert!(check_toolchain(output, "1.97.1", "1.7.0", "0.14.1", "image").is_ok());
        let outcome =
            check_toolchain("cargo 1.97.1\n", "1.97.1", "1.7.0", "0.14.1", "image").unwrap_err();
        assert!(outcome.stderr.contains("does not provide rustc"));
        let outcome = check_toolchain(
            "rustc 1.97.1\ncargo 1.97.1\n1.7.0\n",
            "1.97.1",
            "1.7.0",
            "0.14.1",
            "image",
        )
        .unwrap_err();
        assert!(outcome.stderr.contains("does not provide tea"));
        let outcome = check_toolchain(
            "rustc 1.96.0\ncargo 1.97.1\n1.7.0\nVersion: 0.14.1\n",
            "1.97.1",
            "1.7.0",
            "0.14.1",
            "image",
        )
        .unwrap_err();
        assert!(outcome.stderr.contains("does not match the marker"));
    }

    #[test]
    fn parse_arguments_rejects_unknown_flags() {
        assert!(parse_arguments(&["--bogus".to_string()]).is_err());
        assert!(parse_arguments(&["--root".to_string()]).is_err());
        let args = parse_arguments(&[
            "--root=d".to_string(),
            "--image=ref".to_string(),
            "--marker-file=m".to_string(),
        ])
        .expect("parses");
        assert_eq!(args.root, PathBuf::from("d"));
        assert_eq!(args.image.as_deref(), Some("ref"));
        assert_eq!(args.marker_file, Some(PathBuf::from("m")));
    }
}
