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

/// Unix seconds now.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
