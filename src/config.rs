//! Non-secret settings (`~/.config/meta/config.json`).
//!
//! The app ids are configuration, never code: the owner creates their own
//! Meta app (`meta registration`). Its secrets are kept in the vault (`auth
//! set-app --stdin`), never here. The accounts a sign-in reached are kept
//! here too, so `auth status` answers without reading the Keychain, and so
//! is the R2 bucket for Threads videos without its API token, so `hosting
//! status` does too.
//!
//! What belongs to one account is kept per profile, under
//! `profiles.<name>` ([`Account`]): the apps, the Page, the accounts the
//! sign-ins reached and the R2 bucket. The Graph API version, the redirect
//! page and the port are this machine's, at the top level. A config written
//! before profiles holds the account's settings at the top level too; the
//! profile that adopts that sign-in (`meta profiles adopt <NAME>`) reads
//! them there until its first change moves them under its name.

use std::path::PathBuf;

use pk_cli_config::profile::Profiles;
use pk_cli_config::ConfigStore;
use pk_cli_core::CliError;
use serde::{Deserialize, Serialize};

pub const KEYS: &str = "app_id, threads_app_id, config_id, page, graph_version, redirect_page, port";

/// The keys kept per profile, which `config set` and `config unset` change
/// only with `--profile`.
pub const ACCOUNT_KEYS: &[&str] = &[
    "app_id",
    "app-id",
    "threads_app_id",
    "threads-app-id",
    "config_id",
    "config-id",
    "page",
];

/// The Graph API version meta was written and tested against.
pub const DEFAULT_GRAPH_VERSION: &str = "v27.0";

/// The loopback port a sign-in's answer comes back to unless `port` is set:
/// the port the redirect page forwards to.
pub const DEFAULT_PORT: u16 = 53683;

/// The https page both sign-ins redirect to (`site/callback.html`, published
/// by this repository's GitHub Pages). Meta takes only https redirects outside
/// an app's development mode, and Threads takes no `localhost` at all, so the
/// page sends the browser on to `http://127.0.0.1:53683/callback`, where meta
/// waits. Register it in the app as the redirect URI for Facebook Login and
/// for Threads.
pub const DEFAULT_REDIRECT_PAGE: &str = "https://piekstra.github.io/meta-cli/callback";

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Config {
    /// The Meta app's id (developers.facebook.com, App settings > Basic).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    /// The Threads app id (Use cases > Access the Threads API > Settings).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_app_id: Option<String>,
    /// A Facebook Login for Business configuration id, sent instead of the
    /// permission list when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_id: Option<String>,
    /// The Page to act on when the sign-in reaches several: its id or name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    /// The Graph API version in every Graph request (`v24.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_version: Option<String>,
    /// The https page the sign-ins redirect to; your own copy of
    /// `site/callback.html` when `port` is not the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_page: Option<String>,
    /// The loopback port the redirect page forwards to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,

    /// Set by `auth login`: the Page signed in to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_name: Option<String>,
    /// Set by `auth login`: the Instagram account linked to the Page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ig_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ig_username: Option<String>,
    /// Set by `auth login`: the Threads profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_username: Option<String>,

    /// Set by `hosting set-r2`: the R2 bucket a Threads video is put in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r2: Option<R2Settings>,

    /// The profiles, one account each, by name; every account command
    /// names one with `--profile`. Each one's settings are an [`Account`].
    #[serde(default, skip_serializing_if = "Profiles::is_empty")]
    pub profiles: Profiles,
}

/// One profile's settings: the account fields of [`Config`], under
/// `profiles.<name>`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_app_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ig_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ig_username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r2: Option<R2Settings>,
}

impl Account {
    pub fn is_empty(&self) -> bool {
        *self == Account::default()
    }
}

/// The Cloudflare R2 bucket meta puts each Threads video in, for Threads to
/// fetch (`hosting set-r2`). The bucket's API token is in the vault, never
/// here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct R2Settings {
    /// The Cloudflare account id: 32 hex digits, the first label of the S3
    /// endpoint `https://<account_id>.r2.cloudflarestorage.com`.
    pub account_id: String,
    pub bucket: String,
    /// The bucket's public address as it was stored; read it with
    /// [`R2Settings::public_address`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
}

impl R2Settings {
    /// The bucket's public address, its r2.dev address or a custom domain,
    /// with no trailing `/`: an object `k` is at `<address>/k`. `None` for a
    /// private bucket, whose videos Threads gets by signed links.
    ///
    /// R2's S3 endpoint serves nothing unsigned, so one stored here is no
    /// public address: builds that required --public-url left it as the
    /// stand-in for a private bucket.
    pub fn public_address(&self) -> Option<&str> {
        self.public_url.as_deref().filter(|u| !is_s3_endpoint(u))
    }
}

/// Whether an address is R2's S3 endpoint, an account's or a bucket's.
fn is_s3_endpoint(url: &str) -> bool {
    let host = url.strip_prefix("https://").unwrap_or(url);
    host.trim_end_matches('/').ends_with(".r2.cloudflarestorage.com")
}

impl Config {
    /// The account fields at the top level.
    pub fn account(&self) -> Account {
        Account {
            app_id: self.app_id.clone(),
            threads_app_id: self.threads_app_id.clone(),
            config_id: self.config_id.clone(),
            page: self.page.clone(),
            page_id: self.page_id.clone(),
            page_name: self.page_name.clone(),
            ig_user_id: self.ig_user_id.clone(),
            ig_username: self.ig_username.clone(),
            threads_user_id: self.threads_user_id.clone(),
            threads_username: self.threads_username.clone(),
            r2: self.r2.clone(),
        }
    }

    /// Replace the account fields at the top level.
    pub fn set_account(&mut self, a: Account) {
        self.app_id = a.app_id;
        self.threads_app_id = a.threads_app_id;
        self.config_id = a.config_id;
        self.page = a.page;
        self.page_id = a.page_id;
        self.page_name = a.page_name;
        self.ig_user_id = a.ig_user_id;
        self.ig_username = a.ig_username;
        self.threads_user_id = a.threads_user_id;
        self.threads_username = a.threads_username;
        self.r2 = a.r2;
    }

    pub fn graph_version(&self) -> &str {
        self.graph_version.as_deref().unwrap_or(DEFAULT_GRAPH_VERSION)
    }

    pub fn port(&self) -> u16 {
        self.port.unwrap_or(DEFAULT_PORT)
    }

    pub fn redirect_page(&self) -> &str {
        self.redirect_page.as_deref().unwrap_or(DEFAULT_REDIRECT_PAGE)
    }

    /// `config set <key> <value>`, checked before it is saved.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), CliError> {
        let value = value.trim();
        if value.is_empty() {
            return Err(CliError::Usage(format!("`{key}`: the value is empty")));
        }
        match key {
            "app_id" | "app-id" => {
                check_app_id(value)?;
                self.app_id = Some(value.to_string());
            }
            "threads_app_id" | "threads-app-id" => {
                check_app_id(value)?;
                self.threads_app_id = Some(value.to_string());
            }
            "config_id" | "config-id" => {
                check_app_id(value)?;
                self.config_id = Some(value.to_string());
            }
            "page" => self.page = Some(value.to_string()),
            "redirect_page" | "redirect-page" => {
                let ok = value.starts_with("https://")
                    && !value.contains('#')
                    && !value.contains('@')
                    && value.len() > "https://".len();
                if !ok {
                    return Err(CliError::Usage(
                        "`redirect_page` is an https address with no fragment (your copy of site/callback.html)".into(),
                    ));
                }
                self.redirect_page = Some(value.to_string());
            }
            "graph_version" | "graph-version" => {
                check_graph_version(value)?;
                self.graph_version = Some(value.to_string());
            }
            "port" => {
                let p: u16 = value
                    .parse()
                    .ok()
                    .filter(|p| *p >= 1024)
                    .ok_or_else(|| CliError::Usage("`port` is a number from 1024 to 65535".into()))?;
                self.port = Some(p);
            }
            _ => return Err(CliError::Usage(format!("unknown key `{key}` (keys: {KEYS})"))),
        }
        Ok(())
    }

    pub fn unset(&mut self, key: &str) -> Result<(), CliError> {
        match key {
            "app_id" | "app-id" => self.app_id = None,
            "threads_app_id" | "threads-app-id" => self.threads_app_id = None,
            "config_id" | "config-id" => self.config_id = None,
            "page" => self.page = None,
            "redirect_page" | "redirect-page" => self.redirect_page = None,
            "graph_version" | "graph-version" => self.graph_version = None,
            "port" => self.port = None,
            _ => return Err(CliError::Usage(format!("unknown key `{key}` (keys: {KEYS})"))),
        }
        Ok(())
    }
}

/// The suffix of the copy [`backup_pre_profiles`] keeps:
/// `config.json.pre-profiles`.
pub const PRE_PROFILES_SUFFIX: &str = ".pre-profiles";

/// Where that copy is.
fn pre_profiles_path(store: &ConfigStore) -> Result<PathBuf, CliError> {
    let path = store.path()?;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(PRE_PROFILES_SUFFIX);
    Ok(path.with_file_name(name))
}

/// Keep a copy of the config before a write that takes the account settings meta 0.1 wrote off its top level, so going back to 0.1
/// is a copy back (README: Rolling back). Only 0.1 writes them there, so
/// call it only while `file` has some. The copy is as 0.1 reads it, without
/// `profiles`: no other account's settings go into it. It replaces, whole
/// or not at all, a copy from an earlier upgrade: after a rollback the file
/// 0.1 wrote last is the one to go back to. Run again after a write that
/// failed, it copies the same settings.
pub fn backup_pre_profiles(store: &ConfigStore, file: &Config) -> Result<(), CliError> {
    let backup = pre_profiles_path(store)?;
    let old = Config {
        profiles: Profiles::new(),
        ..file.clone()
    };
    let text = serde_json::to_string_pretty(&old).map_err(|e| CliError::Other(format!("encoding the config: {e}")))?;
    match pk_cli_core::private_file::write(&backup, text.as_bytes(), pk_cli_core::private_file::Replace::Always) {
        Ok(()) => Ok(()),
        Err(e) => Err(CliError::Other(format!(
            "keeping a copy of the config at {} before moving its settings: {e}",
            backup.display()
        ))),
    }
}

/// Remove that copy, which names the adopted account, when the account goes.
/// None there is no error.
pub fn remove_pre_profiles(store: &ConfigStore) -> Result<(), CliError> {
    let backup = pre_profiles_path(store)?;
    match std::fs::remove_file(&backup) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(CliError::Other(format!("removing {}: {e}", backup.display())))
        }
        _ => Ok(()),
    }
}

/// A Meta app id (or a configuration id): digits.
pub fn check_app_id(id: &str) -> Result<(), CliError> {
    if !id.is_empty() && id.len() <= 20 && id.chars().all(|c| c.is_ascii_digit()) {
        Ok(())
    } else {
        Err(CliError::Usage(
            "an app id is digits (the app dashboard's App ID)".into(),
        ))
    }
}

/// `v` followed by a major and a minor version (`v24.0`).
pub fn check_graph_version(v: &str) -> Result<(), CliError> {
    let ok = v
        .strip_prefix('v')
        .and_then(|r| r.split_once('.'))
        .is_some_and(|(a, b)| {
            !a.is_empty()
                && !b.is_empty()
                && a.chars().all(|c| c.is_ascii_digit())
                && b.chars().all(|c| c.is_ascii_digit())
        });
    if ok {
        Ok(())
    } else {
        Err(CliError::Usage(format!(
            "`{v}` is not a Graph API version (like {DEFAULT_GRAPH_VERSION})"
        )))
    }
}

/// A Cloudflare account id: 32 hex digits, kept in lower case.
pub fn check_r2_account_id(id: &str) -> Result<String, CliError> {
    let id = id.trim();
    if id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(id.to_ascii_lowercase())
    } else {
        Err(CliError::Usage(
            "--account-id is the Cloudflare account id: 32 hex digits (R2's Overview shows it)".into(),
        ))
    }
}

/// An R2 bucket name: 3 to 63 lower-case letters, digits and hyphens, not
/// starting or ending with a hyphen.
pub fn check_r2_bucket(name: &str) -> Result<String, CliError> {
    let name = name.trim();
    let ok = (3..=63).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    if ok {
        Ok(name.to_string())
    } else {
        Err(CliError::Usage(
            "--bucket is an R2 bucket name: 3 to 63 lower-case letters, digits and hyphens".into(),
        ))
    }
}

/// A bucket's public address: `https://` and a host name, nothing after it
/// but an optional `/`, which is dropped.
pub fn check_r2_public_url(url: &str) -> Result<String, CliError> {
    let url = url.trim();
    let host = url
        .strip_prefix("https://")
        .map(|h| h.strip_suffix('/').unwrap_or(h))
        .unwrap_or("");
    let ok = host.contains('.')
        && !host.starts_with(['.', '-'])
        && !host.ends_with(['.', '-'])
        && host
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.');
    if ok && is_s3_endpoint(host) {
        Err(CliError::Usage(
            "--public-url is the bucket's public address, and R2's S3 endpoint is private: leave --public-url \
             out, and Threads gets signed links"
                .into(),
        ))
    } else if ok {
        Ok(format!("https://{host}"))
    } else {
        Err(CliError::Usage(
            "--public-url is the bucket's public https address with no path: its r2.dev address \
             (https://pub-<hash>.r2.dev) or a custom domain"
                .into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r2_settings_are_checked() {
        assert_eq!(
            check_r2_account_id("ABCDEFABCDEFABCDABCDEFABCDEFABCD").unwrap(),
            "abcdefabcdefabcdabcdefabcdefabcd"
        );
        assert!(check_r2_account_id("0123").is_err());
        assert_eq!(check_r2_bucket("example-videos").unwrap(), "example-videos");
        for bad in ["ab", "-videos", "videos-", "Videos", "my_videos"] {
            assert!(check_r2_bucket(bad).is_err(), "{bad}");
        }
        assert_eq!(
            check_r2_public_url("https://pub-abcdef.r2.dev/").unwrap(),
            "https://pub-abcdef.r2.dev"
        );
        assert_eq!(
            check_r2_public_url("https://videos.example.com").unwrap(),
            "https://videos.example.com"
        );
        for bad in [
            "http://videos.example.com",
            "https://videos.example.com/threads",
            "https://videos.example.com?x=1",
            "https://user@videos.example.com",
            "https://localhost",
            "https://abcdefabcdefabcdabcdefabcdefabcd.r2.cloudflarestorage.com",
        ] {
            assert!(check_r2_public_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_a_public_address_counts_as_one() {
        let settings = |json: &str| serde_json::from_str::<R2Settings>(json).unwrap();
        let account = "abcdefabcdefabcdabcdefabcdefabcd";
        let with = |url: &str| {
            settings(&format!(
                r#"{{"account_id":"{account}","bucket":"example-videos","public_url":"{url}"}}"#
            ))
        };
        assert_eq!(
            with("https://pub-abcdef.r2.dev").public_address(),
            Some("https://pub-abcdef.r2.dev")
        );
        // The stand-in earlier builds needed for a private bucket.
        for s3 in [
            format!("https://{account}.r2.cloudflarestorage.com"),
            format!("https://example-videos.{account}.r2.cloudflarestorage.com"),
            format!("https://{account}.eu.r2.cloudflarestorage.com"),
        ] {
            assert_eq!(with(&s3).public_address(), None, "{s3}");
        }
        assert_eq!(
            with("https://r2.cloudflarestorage.com.example.com").public_address(),
            Some("https://r2.cloudflarestorage.com.example.com")
        );
        let private = settings(&format!(r#"{{"account_id":"{account}","bucket":"example-videos"}}"#));
        assert_eq!(private.public_address(), None);
        assert!(!serde_json::to_string(&private).unwrap().contains("public_url"));
    }

    #[test]
    fn set_checks_each_key() {
        let mut c = Config::default();
        c.set("app_id", "1000000000000001").unwrap();
        assert!(c.set("app_id", "abc").is_err());
        c.set("graph_version", "v23.0").unwrap();
        assert_eq!(c.graph_version(), "v23.0");
        assert!(c.set("graph_version", "23").is_err());
        assert!(c.set("port", "80").is_err());
        c.set("port", "53683").unwrap();
        assert!(c.set("colour", "x").is_err());
        assert!(c.set("redirect_page", "http://example.com/cb").is_err());
        c.set("redirect_page", "https://example.com/cb").unwrap();
        assert_eq!(c.redirect_page(), "https://example.com/cb");
        c.unset("graph_version").unwrap();
        assert_eq!(c.graph_version(), DEFAULT_GRAPH_VERSION);
    }
}
