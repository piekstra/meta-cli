//! Where secrets are kept: the one seam that knows.
//!
//! meta keeps its secrets in its vault (`pk_cli_auth::vault`, cli-common
//! DESIGN.md §2.5): encrypted owner-only files under `~/.config/meta/vault/`,
//! all under one key, the keychain item `vault-key` in `piekstra.meta`.
//!
//! - [`APP_SECRET`]: the Meta app's secret (`auth set-app`), for Facebook
//!   Login's code exchange and the long-lived token exchange.
//! - [`THREADS_APP_SECRET`]: the Threads app secret, which the app dashboard
//!   shows apart from the Meta app's.
//! - [`FACEBOOK`]: the Facebook Login sign-in ([`FacebookSession`]): the
//!   long-lived user token, the Page's token and the linked Instagram account.
//! - [`THREADS`]: the Threads sign-in ([`ThreadsSession`]).
//! - [`R2`]: the Cloudflare R2 API token meta puts Threads videos in the
//!   bucket with ([`R2Credentials`], `hosting set-r2 --stdin`).
//!
//! A run with nothing stored reads no keychain item at all.
//!
//! Each profile keeps its entries under its own name, `<profile>/<entry>`
//! ([`Store::for_profile`]); the vault and its one key serve every profile,
//! so adding one asks the keychain for nothing new. The sign-in kept before
//! meta had profiles is the entries under their bare names ([`ENTRIES`]);
//! the profile that adopted it (`meta profiles adopt <NAME>`) reads them
//! there, unmoved.
//!
//! [`KEYCHAIN_SERVICE_ENV`] is for the tests and the smoke run: while it is
//! set, the vault is under `$XDG_CONFIG_HOME/meta/vault`, which must then be
//! set, and its key is a file beside it ([`TestFileKeys`]), not a keychain
//! item. No test reads or writes the keychain.

use std::path::PathBuf;
use std::sync::Arc;

use pk_cli_auth::vault::{self, KeyStore, Vault};
use pk_cli_core::{CliError, Reason};
use pk_cli_secrets::Secret;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{BIN, CMD};

/// Names the keychain service holding the vault's key instead of
/// `piekstra.meta`, and moves the vault under `$XDG_CONFIG_HOME`. For the
/// tests and the smoke run only.
pub const KEYCHAIN_SERVICE_ENV: &str = "META_KEYCHAIN_SERVICE";

pub const APP_SECRET: &str = "app-secret";
pub const THREADS_APP_SECRET: &str = "threads-app-secret";
pub const FACEBOOK: &str = "facebook-session";
pub const THREADS: &str = "threads-session";
pub const R2: &str = "r2-credentials";

/// Every entry one account keeps, each under `<profile>/` (or, for the
/// adopted pre-profiles sign-in, its bare name). The order is the one
/// `profiles adopt` looks in.
pub const ENTRIES: [&str; 5] = [FACEBOOK, THREADS, APP_SECRET, THREADS_APP_SECRET, R2];

/// The Facebook Login sign-in: one item, so a rebuilt binary asks once.
#[derive(Clone, Serialize, Deserialize)]
pub struct FacebookSession {
    /// The long-lived user access token (about 60 days).
    pub user_token: String,
    /// When the user token expires, Unix seconds; absent when Meta gave none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_expires_at: Option<u64>,
    /// The Page acted on.
    pub page_id: String,
    pub page_name: String,
    /// The Page's access token, from the long-lived user token, so it has no
    /// expiry of its own.
    pub page_token: String,
    /// The Instagram professional account linked to the Page, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ig_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ig_username: Option<String>,
    /// The permissions granted, as Meta reported them at sign-in.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// When this sign-in was made or last renewed, Unix seconds.
    pub obtained_at: u64,
}

impl std::fmt::Debug for FacebookSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FacebookSession")
            .field("page_id", &self.page_id)
            .field("ig_user_id", &self.ig_user_id)
            .field("user_expires_at", &self.user_expires_at)
            .finish_non_exhaustive()
    }
}

/// The Threads sign-in.
#[derive(Clone, Serialize, Deserialize)]
pub struct ThreadsSession {
    /// The long-lived Threads user access token (about 60 days, renewable).
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    pub user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    /// When the token was issued or last renewed, Unix seconds. Threads
    /// renews a long-lived token only once it is a day old.
    pub obtained_at: u64,
}

impl std::fmt::Debug for ThreadsSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThreadsSession")
            .field("user_id", &self.user_id)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// An R2 API token as S3 credentials: one item, so the key id and the secret
/// are stored and removed together.
#[derive(Clone, Serialize, Deserialize)]
pub struct R2Credentials {
    /// The token's Access Key ID.
    pub access_key_id: String,
    /// Its Secret Access Key, which Cloudflare shows once.
    pub secret_access_key: String,
}

impl std::fmt::Debug for R2Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("R2Credentials")
            .field("access_key_id", &self.access_key_id)
            .finish_non_exhaustive()
    }
}

/// meta's vault, as one profile sees it.
#[derive(Clone)]
pub struct Store {
    vault: Arc<Vault>,
    /// `<profile>/` before each entry's name; `None` for the bare names the
    /// adopted pre-profiles sign-in keeps.
    prefix: Option<String>,
}

impl Store {
    /// The store every command uses: the vault of `piekstra.meta`, or with
    /// [`KEYCHAIN_SERVICE_ENV`] a test's, with each entry under `prefix/`
    /// (`None`: the bare names of the adopted pre-profiles sign-in).
    pub fn open(prefix: Option<&str>) -> Result<Store, CliError> {
        Ok(Store::with_vault(open_vault()?).for_profile(prefix))
    }

    /// A store over `vault` with bare names: the unit tests' in-memory one.
    pub fn with_vault(vault: Vault) -> Store {
        Store {
            vault: Arc::new(vault),
            prefix: None,
        }
    }

    /// This store with its entries under `prefix/` (`None`: bare names).
    pub fn for_profile(mut self, prefix: Option<&str>) -> Store {
        self.prefix = prefix.map(|p| format!("{p}/"));
        self
    }

    /// The vault entry's full name for one of [`ENTRIES`].
    pub fn entry(&self, name: &str) -> String {
        match &self.prefix {
            Some(p) => format!("{p}{name}"),
            None => name.to_string(),
        }
    }

    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    pub fn secret(&self, name: &str) -> Result<Option<Secret>, CliError> {
        self.vault.get(&self.entry(name)).map_err(remedied)
    }

    pub fn set_secret(&self, name: &str, secret: &Secret) -> Result<(), CliError> {
        self.vault.put(&self.entry(name), secret).map_err(remedied)
    }

    /// Whether an entry is stored, without reading the key.
    pub fn has(&self, name: &str) -> Result<bool, CliError> {
        self.vault.contains(&self.entry(name))
    }

    /// Remove one entry; whether there was one. Reads no keychain item.
    pub fn delete(&self, name: &str) -> Result<bool, CliError> {
        self.vault.delete(&self.entry(name))
    }

    /// Remove every entry of this profile ([`ENTRIES`]); how many there
    /// were. Reads no keychain item.
    pub fn forget(&self) -> Result<usize, CliError> {
        let mut n = 0;
        for e in ENTRIES {
            if self.delete(e)? {
                n += 1;
            }
        }
        Ok(n)
    }

    /// How many entries the vault holds in all, whosever they are: the files
    /// in it but its own `.key.*` ones. Reads no keychain item.
    pub fn entries_left(&self) -> Result<usize, CliError> {
        let dir = self.vault.dir();
        let failed = |e: std::io::Error| CliError::Other(format!("reading {}: {e}", dir.display()));
        let mut n = 0;
        match std::fs::read_dir(dir) {
            Ok(files) => {
                for f in files {
                    if !f.map_err(failed)?.file_name().to_string_lossy().starts_with('.') {
                        n += 1;
                    }
                }
                Ok(n)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(failed(e)),
        }
    }

    /// Remove every entry of every profile and the vault's key; how many
    /// entries there were.
    pub fn clear(&self) -> Result<usize, CliError> {
        self.vault.clear()
    }

    pub fn facebook(&self) -> Result<Option<FacebookSession>, CliError> {
        self.session(FACEBOOK, "Facebook")
    }

    pub fn set_facebook(&self, s: &FacebookSession) -> Result<(), CliError> {
        self.put_session(FACEBOOK, s)
    }

    pub fn threads(&self) -> Result<Option<ThreadsSession>, CliError> {
        self.session(THREADS, "Threads")
    }

    pub fn set_threads(&self, s: &ThreadsSession) -> Result<(), CliError> {
        self.put_session(THREADS, s)
    }

    /// The R2 API token, `None` when there is none. One that does not read
    /// is an error naming the command that replaces it.
    pub fn r2(&self) -> Result<Option<R2Credentials>, CliError> {
        let set_again = || format!("`{CMD} hosting set-r2 --access-key-id <ID> --stdin` stores it again");
        let read = self.vault.get(&self.entry(R2)).map_err(|e| match e.remedy() {
            Some(vault::REMEDY_DELETE_ENTRY) => e.with_remedy(set_again()).because(Reason::CredentialUnreadable),
            _ => remedied(e),
        });
        let Some(text) = read? else {
            return Ok(None);
        };
        serde_json::from_str(text.expose()).map(Some).map_err(|_| {
            CliError::Auth("the stored R2 API token does not read".into())
                .because(Reason::CredentialUnreadable)
                .with_remedy(set_again())
        })
    }

    pub fn set_r2(&self, c: &R2Credentials) -> Result<(), CliError> {
        self.put_session(R2, c)
    }

    /// A stored sign-in, `None` when there is none. A present entry that
    /// does not read is an error, never `None`: treating it as absent would
    /// read as an unexplained logout.
    fn session<T: DeserializeOwned>(&self, name: &str, what: &str) -> Result<Option<T>, CliError> {
        let Some(text) = self.vault.get(&self.entry(name)).map_err(remedied)? else {
            return Ok(None);
        };
        serde_json::from_str(text.expose()).map(Some).map_err(|_| {
            CliError::Auth(format!("the stored {what} sign-in does not read"))
                .because(Reason::CredentialUnreadable)
                .with_remedy(format!("`{CMD} auth login`; the new sign-in replaces it"))
        })
    }

    fn put_session<T: Serialize>(&self, name: &str, value: &T) -> Result<(), CliError> {
        let text = serde_json::to_string(value).map_err(|_| CliError::Other("the sign-in did not serialize".into()))?;
        self.vault.put(&self.entry(name), &Secret::new(text)).map_err(remedied)
    }
}

/// The vault: `piekstra.meta`'s, or with [`KEYCHAIN_SERVICE_ENV`] a
/// test's. Opening it reads no keychain item.
pub fn open_vault() -> Result<Vault, CliError> {
    if hermetic() {
        Ok(hermetic_vault(&test_vault_dir()?))
    } else {
        Vault::for_binary(BIN)
    }
}

/// The vault a hermetic run keeps in `dir` (`$XDG_CONFIG_HOME/meta/vault`),
/// its key a file beside it: for the tests, which also set up the state an
/// older meta left.
pub fn hermetic_vault(dir: &std::path::Path) -> Vault {
    Vault::new(
        TestFileKeys {
            dir: dir.with_file_name("test-keys"),
        },
        dir,
    )
}

/// The vault's errors with meta's own commands as their remedies.
fn remedied(e: CliError) -> CliError {
    match e.remedy() {
        Some(vault::REMEDY_DELETE_ENTRY) => e
            .with_remedy(format!("`{CMD} auth logout`, then sign in again"))
            .because(Reason::CredentialUnreadable),
        Some(vault::REMEDY_CLEAR) => e.with_remedy(format!(
            "`{BIN} --profile <NAME> auth logout --forget` for each profile removes its sign-ins, app secrets \
             and R2 token, and the vault's key once nothing is left; then set the apps and sign in again"
        )),
        _ => e,
    }
}

/// The vault's key as an owner-only file, for the tests and the smoke run
/// alone ([`KEYCHAIN_SERVICE_ENV`]): each `meta` a test runs is a new process
/// on a freshly built binary, which a keychain item would make ask for
/// approval.
struct TestFileKeys {
    dir: PathBuf,
}

impl TestFileKeys {
    fn path(&self, account: &str) -> PathBuf {
        self.dir.join(account.replace(['/', '\\'], "_"))
    }
}

impl KeyStore for TestFileKeys {
    fn get(&self, account: &str) -> Result<Option<Secret>, CliError> {
        match std::fs::read_to_string(self.path(account)) {
            Ok(v) => Ok(Some(Secret::new(v))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(CliError::Keychain(format!("reading the test key: {e}"))),
        }
    }

    fn set(&self, account: &str, value: &Secret) -> Result<(), CliError> {
        let io = |e: std::io::Error| CliError::Keychain(format!("writing the test key: {e}"));
        pk_cli_core::private_file::create_dir_all(&self.dir).map_err(io)?;
        pk_cli_core::private_file::write(
            &self.path(account),
            value.expose().as_bytes(),
            pk_cli_core::private_file::Replace::Always,
        )
        .map_err(io)
    }

    fn delete(&self, account: &str) -> Result<bool, CliError> {
        match std::fs::remove_file(self.path(account)) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(CliError::Keychain(format!("removing the test key: {e}"))),
        }
    }
}

/// Whether [`KEYCHAIN_SERVICE_ENV`] points the store elsewhere: a test or the
/// smoke run. A value that is not UTF-8 still counts as set, so it never
/// falls back to the real service; a blank one names no service.
pub fn hermetic() -> bool {
    std::env::var_os(KEYCHAIN_SERVICE_ENV)
        .map(|v| v.to_string_lossy().trim().to_string())
        .is_some_and(|v| !v.is_empty())
}

/// A test's vault: under `$XDG_CONFIG_HOME/meta`, which must be set, so a test
/// never opens the owner's `~/.config/meta/vault`.
fn test_vault_dir() -> Result<PathBuf, CliError> {
    match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(base) => Ok(PathBuf::from(base).join(BIN).join("vault")),
        None => Err(CliError::Usage(format!(
            "{KEYCHAIN_SERVICE_ENV} is for tests and goes with XDG_CONFIG_HOME, so a test's \
             vault is never the owner's"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pk_cli_auth::vault::MemoryKeys;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("meta-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn facebook() -> FacebookSession {
        FacebookSession {
            user_token: "synthetic-user-token".into(),
            user_expires_at: Some(1_900_000_000),
            page_id: "100000000000001".into(),
            page_name: "Example Page".into(),
            page_token: "synthetic-page-token".into(),
            ig_user_id: Some("17800000000000001".into()),
            ig_username: Some("example.designs".into()),
            scopes: vec!["pages_show_list".into()],
            obtained_at: 1,
        }
    }

    #[test]
    fn sessions_round_trip_and_a_bad_entry_is_an_error() {
        let dir = tmp("session");
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), &dir));
        assert!(store.facebook().unwrap().is_none());
        assert!(!store.has(FACEBOOK).unwrap());
        store.set_facebook(&facebook()).unwrap();
        assert!(store.has(FACEBOOK).unwrap());
        assert_eq!(store.facebook().unwrap().unwrap().page_token, "synthetic-page-token");
        store.vault().put(FACEBOOK, &Secret::new("{nope")).unwrap();
        let e = store.facebook().unwrap_err();
        assert_eq!(e.exit_code(), 3);
        assert!(!e.to_string().contains("nope"));
        assert!(store.delete(FACEBOOK).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn debug_shows_no_token() {
        let s = format!("{:?}", facebook());
        assert!(!s.contains("synthetic"), "{s}");
        let r2 = R2Credentials {
            access_key_id: "0123456789abcdef0123456789abcdef".into(),
            secret_access_key: "synthetic-r2-secret".into(),
        };
        assert!(!format!("{r2:?}").contains("synthetic"));
    }

    #[test]
    fn the_r2_token_round_trips() {
        let dir = tmp("r2");
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), &dir));
        assert!(store.r2().unwrap().is_none());
        store
            .set_r2(&R2Credentials {
                access_key_id: "0123456789abcdef0123456789abcdef".into(),
                secret_access_key: "synthetic-r2-secret".into(),
            })
            .unwrap();
        assert!(store.has(R2).unwrap());
        assert_eq!(store.r2().unwrap().unwrap().secret_access_key, "synthetic-r2-secret");
        store.vault().put(R2, &Secret::new("{nope")).unwrap();
        assert_eq!(store.r2().unwrap_err().exit_code(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
