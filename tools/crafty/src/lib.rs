//! crafty 3.0 framework toolkit (see crafty/design/rust-3.0/design.md).
//!
//! Phase B contains the shared protocol types, the deterministic image-input hash and the
//! version reader. Phase C adds the `report`, `workflow` and `check` subcommands, Phase D1 adds
//! `claim`, `history`, `wait` and `runtime`, Phase D2 adds `merge`, and Phase E1 adds the host
//! family (`provision`, `host-provision`, `repo-context`, `gitea-env`, `tea-setup`,
//! `image-preflight`).

pub mod agent_plan;
mod argparse;
pub mod audit;
pub mod check;
pub mod claim;
mod cli;
mod creds;
pub mod history;
mod host;
pub mod host_provision;
pub mod image_hash;
pub mod image_preflight;
pub mod merge;
pub mod protocol;
pub mod provision;
mod pyjson;
pub mod release;
pub mod report;
pub mod runtime;
pub mod session;
mod shell;
mod tea;
mod urls;
pub mod version;
pub mod wait;
pub mod workflow;
pub mod worktree;

/// Exit codes shared by every subcommand (mirrors the Python tools they replace).
pub const EXIT_OK: i32 = 0;
pub const EXIT_FAIL: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
