//! `meta profiles list|add|rename|remove|adopt` (cli-common's
//! `ProfilesCommand`), and what meta keeps under a profile's name.
//!
//! A profile is one account: a Facebook Page with its Instagram account,
//! a Threads profile, the apps they sign in through and the R2 bucket. Its
//! settings are `profiles.<name>` in the config ([`Account`]) and its
//! secrets the vault entries `<name>/<entry>` ([`store::ENTRIES`]). The
//! sign-in meta kept before it had profiles is the same entries under their
//! bare names and the account fields at the top of the config; `adopt`
//! names it without moving anything, so no keychain item changes.

use pk_cli_auth::vault::{ProfileMove, Vault};
use pk_cli_config::profile::command::{self, update_in, Change, ProfileHost, ProfilesCommand};
use pk_cli_config::profile::{ProfileName, Profiles};
use pk_cli_config::ConfigStore;
use pk_cli_core::CliError;

use super::Ctx;
use crate::config::{Account, Config};
use crate::store::{self, ENTRIES};
use crate::BIN;

pub fn run(ctx: &Ctx, cmd: &ProfilesCommand) -> Result<(), CliError> {
    let vault = store::open_vault()?;
    let host = Host {
        config: &ctx.store_cfg,
        vault: &vault,
    };
    command::run(cmd, &host, &ctx.common)
}

/// The `profiles` command's view of meta: the profiles in its config, and
/// each one's vault entries.
pub struct Host<'a> {
    pub config: &'a ConfigStore,
    pub vault: &'a Vault,
}

impl ProfileHost for Host<'_> {
    fn bin(&self) -> &str {
        BIN
    }

    fn load(&self) -> Result<Profiles, CliError> {
        Ok(self.config.load::<Config>()?.profiles)
    }

    fn save(&self, profiles: &Profiles) -> Result<(), CliError> {
        self.config.update(|cfg: &mut Config| {
            cfg.profiles = profiles.clone();
            Ok(())
        })
    }

    fn update(&self, change: Change<'_>) -> Result<(), CliError> {
        update_in(self.config, |cfg: &mut Config| &mut cfg.profiles, change)
    }

    fn rename_data(&self, from: &ProfileName, to: &ProfileName) -> Result<(), CliError> {
        let cfg: Config = self.config.load()?;
        if cfg.profiles.legacy_credential(from).is_some() {
            // The adopted sign-in stays under its bare names: the profile
            // points at them, whatever it is called.
            return Ok(());
        }
        let moved = self.vault.rename_profile(from.as_str(), to.as_str())?;
        report(&moved);
        Ok(())
    }

    fn remove_data(&self, name: &ProfileName, legacy: Option<&str>) -> Result<(), CliError> {
        if legacy.is_some() {
            // The adopted sign-in: the account fields still at the top of
            // the config, then its bare entries. Each step is safe to run
            // again (settings already cleared, an entry already gone), and
            // the profile stays in the config until both are done, still
            // pointing at the sign-in, so a re-run after a failure finishes.
            // The sign-in is this profile's only while it still points at
            // it: renamed meanwhile, it is another's, and nothing goes.
            self.config.update(|cfg: &mut Config| {
                if cfg.profiles.legacy_credential(name).is_none() {
                    return Err(CliError::Other(format!(
                        "profile `{name}` was changed by another command meanwhile; nothing was removed"
                    ))
                    .with_remedy(format!("`{BIN} profiles list`, then run this again")));
                }
                if !cfg.account().is_empty() {
                    crate::config::backup_pre_profiles(self.config)?;
                    cfg.set_account(Account::default());
                }
                Ok(())
            })?;
            for e in ENTRIES {
                self.vault.delete(e)?;
            }
            return Ok(());
        }
        let removed = self.vault.remove_profile(name.as_str())?;
        report(&removed);
        Ok(())
    }

    /// The first of meta's entries ([`ENTRIES`]: `facebook-session`, then
    /// `threads-session`, `app-secret`, `threads-app-secret`,
    /// `r2-credentials`) stored under its bare name, the way meta kept them
    /// before profiles. `Vault::contains` looks for the entry's file and
    /// reads no keychain item, so this never raises a dialog.
    fn legacy_credential(&self) -> Result<Option<String>, CliError> {
        for e in ENTRIES {
            if self.vault.contains(e)? {
                return Ok(Some(e.to_string()));
            }
        }
        Ok(None)
    }
}

/// Whether any profile, or the pre-profiles sign-in (adopted or not), still
/// keeps an entry in the vault. Looks for the entries' files and reads no
/// keychain item. Call it under the lock the clear after it takes, with the
/// config read there, so a profile signed in meanwhile is seen.
pub fn anything_kept(cfg: &Config, vault: &Vault) -> Result<bool, CliError> {
    let mut prefixes = vec![String::new()];
    for name in cfg.profiles.names() {
        if cfg.profiles.legacy_credential(name).is_none() {
            prefixes.push(format!("{name}/"));
        }
    }
    for p in &prefixes {
        for e in ENTRIES {
            if vault.contains(&format!("{p}{e}"))? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Say so when the vault holds files that do not decrypt: a rename or a
/// removal cannot tell whose they are, and leaves them.
fn report(m: &ProfileMove) {
    if m.unreadable > 0 {
        eprintln!(
            "warning: {} file(s) in meta's vault do not decrypt and were left as they are; \
             `{BIN} --profile <NAME> auth logout --forget` for the last profile clears the vault",
            m.unreadable
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pk_cli_auth::vault::MemoryKeys;
    use pk_cli_secrets::Secret;
    use std::path::PathBuf;
    use std::sync::Arc;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("meta-profiles-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn name(s: &str) -> ProfileName {
        ProfileName::parse(s).unwrap()
    }

    fn put(vault: &Vault, entry: &str) {
        vault.put(entry, &Secret::new(format!("synthetic {entry}"))).unwrap();
    }

    #[test]
    fn legacy_is_found_by_its_bare_entries_without_reading_the_key() {
        let dir = tmp("legacy");
        let keys = Arc::new(MemoryKeys::new());
        let vault = Vault::new(keys.clone(), dir.join("vault"));
        let config = ConfigStore::new(BIN)
            .with_override(Some(dir.join("config.json")))
            .with_lock_dir(&dir);
        let host = Host {
            config: &config,
            vault: &vault,
        };
        assert_eq!(host.legacy_credential().unwrap(), None);
        // A profile's own entries are not the pre-profiles sign-in.
        put(&vault, "work/facebook-session");
        assert_eq!(host.legacy_credential().unwrap(), None);
        put(&vault, store::THREADS);
        // A fresh vault value over the same files: what `adopt` runs with.
        let fresh_keys = Arc::new(MemoryKeys::new());
        let fresh = Vault::new(fresh_keys.clone(), dir.join("vault"));
        let host = Host {
            config: &config,
            vault: &fresh,
        };
        assert_eq!(host.legacy_credential().unwrap().as_deref(), Some(store::THREADS));
        assert_eq!(fresh_keys.reads(), 0, "looking reads no keychain item");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_moves_a_profiles_entries_and_leaves_the_adopted_ones() {
        let dir = tmp("rename");
        let vault = Vault::new(MemoryKeys::new(), dir.join("vault"));
        let config = ConfigStore::new(BIN)
            .with_override(Some(dir.join("config.json")))
            .with_lock_dir(&dir);
        let mut cfg = Config {
            page_id: Some("100000000000001".into()),
            ..Config::default()
        };
        cfg.profiles.add(name("work"));
        cfg.profiles.adopt_legacy(name("home"), store::FACEBOOK).unwrap();
        config.save(&cfg).unwrap();
        put(&vault, "work/facebook-session");
        put(&vault, "work/r2-credentials");
        put(&vault, store::FACEBOOK);
        let host = Host {
            config: &config,
            vault: &vault,
        };

        host.rename_data(&name("work"), &name("job")).unwrap();
        assert_eq!(
            vault.names().unwrap(),
            vec!["facebook-session", "job/facebook-session", "job/r2-credentials"]
        );
        host.rename_data(&name("home"), &name("house")).unwrap();
        assert!(vault.contains(store::FACEBOOK).unwrap());

        // Removing a profile takes its entries; removing the adopted one
        // takes the bare entries and the old top-level account fields.
        host.remove_data(&name("job"), None).unwrap();
        assert_eq!(vault.names().unwrap(), vec!["facebook-session"]);
        host.remove_data(&name("home"), Some(store::FACEBOOK)).unwrap();
        assert!(vault.names().unwrap().is_empty());
        let after: Config = config.load().unwrap();
        assert_eq!(after.page_id, None);
        assert_eq!(
            after.profiles.names().count(),
            2,
            "the command removes the config entry"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A removal of the adopted profile that fails after its first step (the
    /// top-level settings cleared, the keychain then out of reach) finishes
    /// when run again, with entries already gone counted as done, and the
    /// config from before profiles is kept once.
    #[test]
    fn removing_the_adopted_profile_resumes_after_a_failure() {
        let dir = tmp("remove-resume");
        let keys = Arc::new(MemoryKeys::new());
        let vault = Vault::new(keys.clone(), dir.join("vault"));
        let config = ConfigStore::new(BIN)
            .with_override(Some(dir.join("config.json")))
            .with_lock_dir(&dir);
        let mut cfg = Config {
            app_id: Some("100000000000009".into()),
            ..Config::default()
        };
        cfg.profiles.adopt_legacy(name("home"), store::FACEBOOK).unwrap();
        config.save(&cfg).unwrap();
        put(&vault, store::FACEBOOK);
        put(&vault, store::APP_SECRET);
        let host = Host {
            config: &config,
            vault: &vault,
        };

        keys.cut_off();
        assert!(host.remove_data(&name("home"), Some(store::FACEBOOK)).is_err());
        let after: Config = config.load().unwrap();
        assert_eq!(after.app_id, None, "the first step ran");
        assert!(vault.contains(store::FACEBOOK).unwrap(), "the entries are still there");
        let backup = dir.join("config.json.pre-profiles");
        let kept: Config = serde_json::from_slice(&std::fs::read(&backup).unwrap()).unwrap();
        assert_eq!(kept.app_id.as_deref(), Some("100000000000009"));

        keys.reconnect();
        vault.delete(store::APP_SECRET).unwrap();
        host.remove_data(&name("home"), Some(store::FACEBOOK)).unwrap();
        assert!(vault.names().unwrap().is_empty());
        // Run once more: nothing left to do is not an error, and the copy
        // from before profiles is not replaced.
        host.remove_data(&name("home"), Some(store::FACEBOOK)).unwrap();
        let kept: Config = serde_json::from_slice(&std::fs::read(&backup).unwrap()).unwrap();
        assert_eq!(kept.app_id.as_deref(), Some("100000000000009"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A rename that fails partway (the keychain out of reach) moves nothing
    /// for good and finishes when run again.
    #[test]
    fn a_rename_resumes_after_a_failure() {
        let dir = tmp("rename-resume");
        let keys = Arc::new(MemoryKeys::new());
        let vault = Vault::new(keys.clone(), dir.join("vault"));
        let config = ConfigStore::new(BIN)
            .with_override(Some(dir.join("config.json")))
            .with_lock_dir(&dir);
        let mut cfg = Config::default();
        cfg.profiles.add(name("work"));
        config.save(&cfg).unwrap();
        put(&vault, "work/facebook-session");
        put(&vault, "work/threads-session");
        let host = Host {
            config: &config,
            vault: &vault,
        };
        keys.cut_off();
        assert!(host.rename_data(&name("work"), &name("job")).is_err());
        keys.reconnect();
        // One entry already moved by an earlier, interrupted run.
        let v = vault.get("work/threads-session").unwrap().unwrap();
        vault.put("job/threads-session", &v).unwrap();
        host.rename_data(&name("work"), &name("job")).unwrap();
        assert_eq!(
            vault.names().unwrap(),
            vec!["job/facebook-session", "job/threads-session"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
