//! Command implementations. [`run`] builds a [`Ctx`] and dispatches.

pub mod api;
pub mod auth;
pub mod comments;
pub mod config;
pub mod hosting;
pub mod posts;
pub mod setup;
pub mod sources;

use std::path::PathBuf;

use clap::CommandFactory;
use pk_cli_auth::refresh_lock::RefreshLock;
use pk_cli_config::ConfigStore;
use pk_cli_core::{CliError, CommonArgs};
use pk_cli_selfupdate::Updater;
use serde_json::Value;

use crate::cli::{AccountsCmd, Cli, Command};
use crate::config::Config;
use crate::platform::Platform;
use crate::store::{self, Store};
use crate::{BIN, REPO};

/// Points every Meta host (Graph, Threads, the sign-in pages and the upload
/// host) and R2's (its S3 endpoint and the bucket's public address) at one
/// root, for the tests and the smoke run. Honored only with
/// `META_KEYCHAIN_SERVICE` set, so it can never send the owner's real token
/// elsewhere.
pub const TEST_ROOT_ENV: &str = "META_TEST_ROOT";

pub fn run(cli: &Cli) -> Result<(), CliError> {
    let ctx = Ctx::new(cli.common.clone(), cli.config.clone(), cli.platform);
    match &cli.command {
        Command::Auth(cmd) => auth::run(&ctx, cmd),
        Command::Registration => setup::registration(&ctx),
        Command::Accounts(AccountsCmd::List) => setup::accounts(&ctx),
        Command::Posts(cmd) => posts::run(&ctx, cmd),
        Command::Comments(cmd) => comments::run(&ctx, cmd),
        Command::Api(a) => api::run(&ctx, a),
        Command::Config(cmd) => config::run(&ctx, cmd),
        Command::Hosting(cmd) => hosting::run(&ctx, cmd),
        Command::SelfUpdate(args) => Updater {
            repo: REPO.into(),
            binary: BIN.into(),
            target: env!("BUILD_TARGET").into(),
            current: env!("CARGO_PKG_VERSION").into(),
        }
        .run(args, ctx.json(), ctx.common.quiet),
        Command::Completions { shell } => {
            clap_complete::generate(*shell, &mut Cli::command(), BIN, &mut std::io::stdout());
            Ok(())
        }
        Command::Info => setup::info(&ctx),
    }
}

pub struct Ctx {
    pub common: CommonArgs,
    pub store_cfg: ConfigStore,
    pub platform: Option<Platform>,
}

impl Ctx {
    pub fn new(common: CommonArgs, config: Option<PathBuf>, platform: Option<Platform>) -> Self {
        Ctx {
            common,
            store_cfg: ConfigStore::new(BIN).with_override(config),
            platform,
        }
    }

    pub fn json(&self) -> bool {
        self.common.json
    }

    pub fn note(&self, msg: impl AsRef<str>) {
        if !self.common.quiet {
            eprintln!("{}", msg.as_ref());
        }
    }

    pub fn config(&self) -> Result<Config, CliError> {
        self.store_cfg.load()
    }

    pub fn save_config(&self, cfg: &Config) -> Result<(), CliError> {
        self.store_cfg.save(cfg)
    }

    /// The vault. Opening it reads no keychain item.
    pub fn store(&self) -> Result<Store, CliError> {
        Store::open()
    }

    /// The renewal lock: meta's own, or a test's beside its config.
    pub fn lock(&self) -> Result<RefreshLock, CliError> {
        if store::hermetic() {
            let path = self.store_cfg.path()?;
            let dir = path.parent().unwrap_or(std::path::Path::new("."));
            Ok(RefreshLock::at(dir.join("token-refresh.lock")))
        } else {
            RefreshLock::for_binary(BIN)
        }
    }

    /// The hosts a run talks to, or the test root for all of them.
    pub fn hosts(&self, cfg: &Config) -> Hosts {
        let v = cfg.graph_version();
        let root = std::env::var(TEST_ROOT_ENV)
            .ok()
            .filter(|r| !r.trim().is_empty() && store::hermetic());
        match root {
            Some(r) => {
                let r = r.trim_end_matches('/');
                Hosts {
                    facebook_dialog: format!("{r}/facebook/{v}/dialog/oauth"),
                    graph: format!("{r}/graph/{v}"),
                    graph_video: format!("{r}/graph/{v}"),
                    graph_token: format!("{r}/graph/{v}/oauth/access_token"),
                    rupload: format!("{r}/rupload"),
                    threads_authorize: format!("{r}/threads-web/oauth/authorize"),
                    threads_root: format!("{r}/threads"),
                    threads: format!("{r}/threads/{THREADS_VERSION}"),
                    version: v.to_string(),
                    test_root: Some(r.to_string()),
                }
            }
            None => Hosts {
                facebook_dialog: format!("https://www.facebook.com/{v}/dialog/oauth"),
                graph: format!("https://graph.facebook.com/{v}"),
                graph_video: format!("https://graph-video.facebook.com/{v}"),
                graph_token: format!("https://graph.facebook.com/{v}/oauth/access_token"),
                rupload: "https://rupload.facebook.com".into(),
                threads_authorize: "https://threads.com/oauth/authorize".into(),
                threads_root: "https://graph.threads.com".into(),
                threads: format!("https://graph.threads.com/{THREADS_VERSION}"),
                version: v.to_string(),
                test_root: None,
            },
        }
    }

    /// The platform a command needs, or exit 2 naming the flag.
    pub fn need_platform(&self, what: &str) -> Result<Platform, CliError> {
        self.platform.ok_or_else(|| {
            CliError::Usage(format!(
                "{what} needs --platform instagram, facebook or threads (or META_PLATFORM)"
            ))
        })
    }
}

/// The Threads API's version path.
pub const THREADS_VERSION: &str = "v1.0";

/// The hosts a run talks to.
#[derive(Clone, Debug)]
pub struct Hosts {
    pub facebook_dialog: String,
    pub graph: String,
    /// The video host a Page video is published through.
    pub graph_video: String,
    pub graph_token: String,
    pub rupload: String,
    pub threads_authorize: String,
    /// graph.threads.com without a version: its token endpoints live there.
    pub threads_root: String,
    pub threads: String,
    pub version: String,
    /// The test root every host is under, in a hermetic run.
    pub test_root: Option<String>,
}

impl Hosts {
    /// R2's S3 endpoint for an account (`https://<account>.r2.cloudflarestorage.com`),
    /// or the test root's `/r2/<account>`.
    pub fn r2_endpoint(&self, account_id: &str) -> String {
        match &self.test_root {
            Some(r) => format!("{r}/r2/{account_id}"),
            None => format!("https://{account_id}.r2.cloudflarestorage.com"),
        }
    }

    /// Where a public `https://` address is read from: itself, or the test
    /// root's `/public/<host>/<path>`.
    pub fn public(&self, url: &str) -> String {
        match (&self.test_root, url.strip_prefix("https://")) {
            (Some(r), Some(rest)) => format!("{r}/public/{rest}"),
            _ => url.to_string(),
        }
    }
}

/// A DTO as JSON.
pub fn to_json<T: serde::Serialize>(dto: &T) -> Result<Value, CliError> {
    serde_json::to_value(dto).map_err(|e| CliError::Other(format!("serializing the output: {e}")))
}

/// An id Meta gave: digits, or digits joined by `_` (a Page post is
/// `<page>_<post>`), so it can go into a path as it is.
pub fn check_id(id: &str, what: &str) -> Result<(), CliError> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|c| c.is_ascii_digit() || c == '_')
        && !id.starts_with('_')
        && !id.ends_with('_');
    if ok {
        Ok(())
    } else {
        Err(CliError::Usage(format!(
            "`{}` is not a {what} id (digits; `{BIN} posts list` shows them)",
            crate::dto::one_line(id, 40)
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_digits() {
        assert!(check_id("17900000000000001", "post").is_ok());
        assert!(check_id("100000000000001_200000000000001", "post").is_ok());
        for bad in ["", "12a", "../x", "1 2", "_1", "1_"] {
            assert_eq!(check_id(bad, "post").unwrap_err().exit_code(), 2);
        }
    }
}
