//! Command implementations. [`run`] builds a [`Ctx`] and dispatches.

pub mod api;
pub mod auth;
pub mod comments;
pub mod config;
pub mod hosting;
pub mod posts;
pub mod profiles;
pub mod setup;
pub mod sources;

use std::path::PathBuf;

use clap::CommandFactory;
use pk_cli_auth::refresh_lock::RefreshLock;
use pk_cli_config::profile::ProfileName;
use pk_cli_config::ConfigStore;
use pk_cli_core::{CliError, CommonArgs};
use pk_cli_selfupdate::Updater;
use serde_json::Value;

use crate::cli::{AccountsCmd, AuthCmd, Cli, Command, ConfigCmd};
use crate::config::Config;
use crate::platform::Platform;
use crate::store::{self, Store};
use crate::{BIN, CMD, REPO};

/// Points every Meta host (Graph, Threads, the sign-in pages and the upload
/// host) and R2's (its S3 endpoint and the bucket's public address) at one
/// root, for the tests and the smoke run. Honored only with
/// `META_KEYCHAIN_SERVICE` set, so it can never send the owner's real token
/// elsewhere.
pub const TEST_ROOT_ENV: &str = "META_TEST_ROOT";

pub fn run(cli: &Cli) -> Result<(), CliError> {
    let mut ctx = Ctx::new(cli.common.clone(), cli.config.clone(), cli.platform);
    // `--profile` first, before any keychain or network work: a command
    // that touches an account names one, and there is no default.
    match needs_profile(cli) {
        Need::Always => ctx.require_profile(cli.profile.profile.as_deref())?,
        Need::IfGiven if cli.profile.profile.is_some() => ctx.require_profile(cli.profile.profile.as_deref())?,
        _ => {}
    }
    let ctx = ctx;
    match &cli.command {
        Command::Auth(cmd) => auth::run(&ctx, cmd),
        Command::Profiles(cmd) => profiles::run(&ctx, cmd),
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

/// Whether a command needs `--profile`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// It touches an account or its credentials.
    Always,
    /// It touches none, and shows one profile's settings when given one.
    IfGiven,
    /// It touches none (`info`, `profiles`, `self-update`, `completions`,
    /// `config path`).
    Never,
}

/// Which commands need `--profile` (DESIGN.md §2.5): every one that touches
/// an account or its credentials. `config set` and `config unset` need it
/// for the keys kept per profile only; `auth key`, which checks the one
/// vault key every profile shares, needs none.
pub fn needs_profile(cli: &Cli) -> Need {
    match &cli.command {
        // The vault's key is one for every profile: `auth key` checks it
        // whatever profile is named, so it needs none.
        Command::Auth(AuthCmd::Key(_)) => Need::IfGiven,
        Command::Auth(_)
        | Command::Accounts(_)
        | Command::Posts(_)
        | Command::Comments(_)
        | Command::Api(_)
        | Command::Hosting(_) => Need::Always,
        Command::Config(ConfigCmd::Set { key, .. } | ConfigCmd::Unset { key }) => {
            if crate::config::ACCOUNT_KEYS.contains(&key.as_str()) {
                Need::Always
            } else {
                Need::IfGiven
            }
        }
        Command::Config(ConfigCmd::Show) | Command::Registration => Need::IfGiven,
        Command::Config(ConfigCmd::Path)
        | Command::Profiles(_)
        | Command::SelfUpdate(_)
        | Command::Completions { .. }
        | Command::Info => Need::Never,
    }
}

pub struct Ctx {
    pub common: CommonArgs,
    pub store_cfg: ConfigStore,
    pub platform: Option<Platform>,
    /// The profile this run acts on, once `--profile` has been checked.
    pub profile: Option<ProfileName>,
}

impl Ctx {
    pub fn new(common: CommonArgs, config: Option<PathBuf>, platform: Option<Platform>) -> Self {
        Ctx {
            common,
            store_cfg: ConfigStore::new(BIN).with_override(config),
            platform,
            profile: None,
        }
    }

    /// Check `--profile` against the configured profiles (exit 2 listing
    /// them when it is missing or unknown) and act on it from here on.
    pub fn require_profile(&mut self, given: Option<&str>) -> Result<(), CliError> {
        let file: Config = self.store_cfg.load()?;
        let name = pk_cli_config::profile::require(given, &file.profiles, BIN)?;
        crate::set_profile(name.as_str());
        self.profile = Some(name);
        Ok(())
    }

    /// The profile this run acts on; an error when the command never
    /// checked one (a bug: [`needs_profile`] decides).
    pub fn profile(&self) -> Result<&ProfileName, CliError> {
        self.profile
            .as_ref()
            .ok_or_else(|| CliError::Other("this command runs without a profile".into()))
    }

    /// The config file as it is on disk, every profile included.
    pub fn config_file(&self) -> Result<Config, CliError> {
        self.store_cfg.load()
    }

    pub fn json(&self) -> bool {
        self.common.json
    }

    pub fn note(&self, msg: impl AsRef<str>) {
        if !self.common.quiet {
            eprintln!("{}", msg.as_ref());
        }
    }

    /// The settings as this run's profile sees them: this machine's at the
    /// top level, with the account fields replaced by the profile's own.
    /// The profile that adopted the pre-profiles sign-in reads the old
    /// top-level fields until its first change moves them under its name.
    /// Without a profile, the file as it is.
    pub fn config(&self) -> Result<Config, CliError> {
        let mut file = self.config_file()?;
        if let Some(name) = &self.profile {
            let account = account_of(&file, name)?;
            file.set_account(account);
        }
        Ok(file)
    }

    /// Save `cfg`, a view [`Ctx::config`] gave: this machine's settings at
    /// the top level, and the account fields under the profile. Saving for
    /// the adopted profile moves the old top-level account fields under its
    /// name.
    pub fn save_config(&self, cfg: &Config) -> Result<(), CliError> {
        let Some(name) = &self.profile else {
            return self.store_cfg.save(cfg);
        };
        let mut file = self.config_file()?;
        file.graph_version = cfg.graph_version.clone();
        file.redirect_page = cfg.redirect_page.clone();
        file.port = cfg.port;
        file.profiles.set_settings(name, &cfg.account())?;
        if file.profiles.legacy_credential(name).is_some() && !file.account().is_empty() {
            // The first write that moves the pre-profiles settings: keep the
            // file as it was, for a rollback to 0.1.
            crate::config::backup_pre_profiles(&self.store_cfg)?;
            file.set_account(crate::config::Account::default());
        }
        self.store_cfg.save(&file)
    }

    /// The vault, with this run's profile's entries. Opening it reads no
    /// keychain item.
    pub fn store(&self) -> Result<Store, CliError> {
        let name = self.profile()?;
        let adopted = self.config_file()?.profiles.legacy_credential(name).is_some();
        Store::open(if adopted { None } else { Some(name.as_str()) })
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

/// `name`'s account settings: its own, or for the profile that adopted the
/// pre-profiles sign-in and has none of its own yet, the old top-level ones.
pub fn account_of(file: &Config, name: &ProfileName) -> Result<crate::config::Account, CliError> {
    let own: crate::config::Account = file.profiles.settings(name)?;
    if own.is_empty() && file.profiles.legacy_credential(name).is_some() {
        Ok(file.account())
    } else {
        Ok(own)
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
            "`{}` is not a {what} id (digits; `{CMD} posts list` shows them)",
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
