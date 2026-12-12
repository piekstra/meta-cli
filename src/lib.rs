//! meta: an Instagram professional account, a Facebook Page and Threads from
//! the command line, through Meta's official APIs. `main` parses the command
//! tree and dispatches; the modules hold the rest so the tests can reach them.

pub mod app;
pub mod cli;
pub mod commands;
pub mod config;
pub mod dto;
pub mod facebook;
pub mod graph;
pub mod instagram;
pub mod mp4;
pub mod platform;
pub mod r2;
pub mod sigv4;
pub mod store;
pub mod threads;
pub mod time;
pub mod upload;

pub const BIN: &str = "meta";
pub const REPO: &str = "piekstra/meta-cli";

/// The profile this run acts on, once `--profile` has been checked.
static PROFILE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Record the profile this run acts on, for [`CMD`]. The first call wins.
pub fn set_profile(name: &str) {
    let _ = PROFILE.set(name.to_string());
}

/// How a message names an account command: `meta --profile <name>`, with
/// the profile this run acts on (`<NAME>` before one is known), so a remedy
/// can be run as it is shown.
#[derive(Clone, Copy, Debug)]
pub struct Invocation;

impl std::fmt::Display for Invocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match PROFILE.get() {
            Some(p) => write!(f, "{BIN} --profile {p}"),
            None => write!(f, "{BIN} --profile <NAME>"),
        }
    }
}

/// `{CMD} auth login` in a message reads `meta --profile <name> auth login`.
pub const CMD: Invocation = Invocation;

/// Unix seconds now.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
