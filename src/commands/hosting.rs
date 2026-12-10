//! `meta hosting set-r2|status|unset`: the public Cloudflare R2 bucket meta
//! puts each Threads video in, since Threads takes a video only as an
//! address it fetches.
//!
//! The account id, the bucket and its public address are configuration; the
//! bucket's API token (its access key id and secret access key) is one vault
//! entry. `status` reads the config and whether the entry exists, which
//! reads no Keychain item; `--check` reads the token and lists the bucket.

use pk_cli_core::{output, CliError, Reason};
use pk_cli_http::BlockingTransport;
use pk_cli_secrets::Secret;
use serde_json::{json, Value};

use super::setup::strip_nulls;
use super::Ctx;
use crate::cli::{HostingCmd, HostingStatusArgs, SetR2Args};
use crate::config::{self, R2Settings};
use crate::r2::{self, Bucket};
use crate::store::{self, R2Credentials};
use crate::BIN;

pub fn run(ctx: &Ctx, cmd: &HostingCmd) -> Result<(), CliError> {
    match cmd {
        HostingCmd::SetR2(a) => set_r2(ctx, a),
        HostingCmd::Status(a) => status(ctx, a),
        HostingCmd::Unset => unset(ctx),
    }
}

/// The command that stores the bucket, for remedies.
pub fn set_r2_hint() -> String {
    format!(
        "`{BIN} hosting set-r2 --account-id <ACCOUNT_ID> --bucket <BUCKET> --public-url <PUBLIC_URL> \
         --access-key-id <ACCESS_KEY_ID> --stdin` with the secret access key on standard input \
         (README: Video hosting for Threads)"
    )
}

fn set_r2(ctx: &Ctx, a: &SetR2Args) -> Result<(), CliError> {
    let given = a.account_id.is_some() || a.bucket.is_some() || a.public_url.is_some() || a.access_key_id.is_some();
    if !given {
        return Err(CliError::Usage(
            "give the bucket's settings (--account-id, --bucket, --public-url), its token (--access-key-id \
             with --stdin), or both"
                .into(),
        ));
    }
    let mut cfg = ctx.config()?;
    let old = cfg.r2.clone();
    // The value given, else the one stored, checked either way.
    fn pick(
        new: &Option<String>,
        old: Option<&str>,
        check: fn(&str) -> Result<String, CliError>,
    ) -> Result<Option<String>, CliError> {
        new.as_deref().or(old).map(check).transpose()
    }
    let account_id = pick(
        &a.account_id,
        old.as_ref().map(|o| o.account_id.as_str()),
        config::check_r2_account_id,
    )?;
    let bucket = pick(
        &a.bucket,
        old.as_ref().map(|o| o.bucket.as_str()),
        config::check_r2_bucket,
    )?;
    let public_url = pick(
        &a.public_url,
        old.as_ref().map(|o| o.public_url.as_str()),
        config::check_r2_public_url,
    )?;
    let (Some(account_id), Some(bucket), Some(public_url)) = (account_id, bucket, public_url) else {
        let missing: Vec<&str> = [
            ("--account-id", a.account_id.is_none()),
            ("--bucket", a.bucket.is_none()),
            ("--public-url", a.public_url.is_none()),
        ]
        .iter()
        .filter(|(_, m)| *m)
        .map(|(f, _)| *f)
        .collect();
        return Err(
            CliError::Usage(format!("R2 hosting is not set yet: give {} too", missing.join(", ")))
                .with_remedy(set_r2_hint()),
        );
    };
    // clap keeps the two together; a half is refused here too, never dropped.
    let creds = match (&a.access_key_id, a.stdin) {
        (Some(id), true) => Some(R2Credentials {
            access_key_id: check_access_key_id(id)?,
            secret_access_key: read_secret()?.expose().to_string(),
        }),
        (None, false) => None,
        _ => {
            return Err(CliError::Usage(
                "--access-key-id and --stdin go together: the id as the flag, the secret on standard input".into(),
            ))
        }
    };
    let store = ctx.store()?;
    if let Some(c) = &creds {
        store.set_r2(c)?;
    }
    cfg.r2 = Some(R2Settings {
        account_id,
        bucket,
        public_url,
    });
    ctx.save_config(&cfg)?;
    let stored = store.has(store::R2)?;
    let v = settings_json(&cfg, stored);
    let mut v = strip_nulls(v);
    v["token_stored"] = creds.is_some().into();
    output::emit(ctx.json(), "hosting-set-r2", v, |v| {
        println!(
            "Threads videos go to the R2 bucket {}, public at {}.",
            v["bucket"].as_str().unwrap_or("-"),
            v["public_url"].as_str().unwrap_or("-")
        );
        if v["token_stored"] == true {
            println!("Its API token is in the Keychain vault.");
        } else if v["credentials_stored"] != true {
            println!(
                "Its API token is not stored yet: --access-key-id <ID> --stdin, with the secret on standard input."
            );
        }
    });
    Ok(())
}

/// The fields `set-r2` and `status` share.
fn settings_json(cfg: &crate::config::Config, stored: bool) -> Value {
    let r2 = cfg.r2.as_ref();
    json!({
        "configured": r2.is_some() && stored,
        "provider": r2.map(|_| "r2"),
        "account_id": r2.map(|r| r.account_id.clone()),
        "bucket": r2.map(|r| r.bucket.clone()),
        "public_url": r2.map(|r| r.public_url.clone()),
        "endpoint": r2.map(|r| format!("https://{}.r2.cloudflarestorage.com", r.account_id)),
        "key_prefix": r2.map(|_| r2::KEY_PREFIX),
        "credentials_stored": stored,
    })
}

fn status(ctx: &Ctx, a: &HostingStatusArgs) -> Result<(), CliError> {
    let cfg = ctx.config()?;
    let store = ctx.store()?;
    let stored = store.has(store::R2)?;
    let mut v = settings_json(&cfg, stored);
    let mut code = 0;
    if let (true, Some(settings)) = (a.check, &cfg.r2) {
        match check(ctx, &store, settings) {
            Ok(checked) => {
                v["valid"] = true.into();
                for (k, x) in checked {
                    v[k] = x;
                }
            }
            Err(e) => {
                v["valid"] = false.into();
                v["error"] = e.to_json()["error"].clone();
                code = e.exit_code();
            }
        }
    }
    let v = strip_nulls(v);
    output::emit(ctx.json(), "hosting-status", v, |v| {
        if v["provider"].is_null() {
            println!(
                "No video hosting is set: Threads posts need --video-url. {}",
                set_r2_hint()
            );
            return;
        }
        println!(
            "Threads videos go to the R2 bucket {} (account {}), public at {}.",
            v["bucket"].as_str().unwrap_or("-"),
            v["account_id"].as_str().unwrap_or("-"),
            v["public_url"].as_str().unwrap_or("-")
        );
        if v["credentials_stored"] != true {
            println!("Its API token is not stored: `{BIN} hosting set-r2 --access-key-id <ID> --stdin`.");
        }
        match (v["valid"].as_bool(), v["public_ok"].as_bool()) {
            (Some(false), _) => println!("Check failed: {}", v["error"]["message"].as_str().unwrap_or("-")),
            (Some(true), Some(true)) => println!(
                "Checked: the token lists the bucket, and {} is served publicly.",
                v["public_checked"].as_str().unwrap_or("-")
            ),
            (Some(true), _) => println!(
                "Checked: the token lists the bucket. It holds no video yet, so the public address is checked \
                 on the first post."
            ),
            (None, _) => {}
        }
        if let Some(d) = v["lifecycle_days"].as_u64() {
            println!("A lifecycle rule deletes its videos {d} day(s) after upload.");
        }
        for w in output::rows_of(v, "warnings") {
            eprintln!("warning: {}", w["message"].as_str().unwrap_or(""));
        }
    });
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

/// List the bucket with the token, read its lifecycle rules, and when it
/// holds a video, read that video's public address. A bucket whose rules do
/// not delete meta's objects, or cannot be read, is a warning: the token
/// works, and the videos may stay public.
fn check(ctx: &Ctx, store: &store::Store, settings: &R2Settings) -> Result<Vec<(&'static str, Value)>, CliError> {
    let creds = store.r2()?.ok_or_else(no_token)?;
    let hosts = ctx.hosts(&ctx.config()?);
    let transport = BlockingTransport::new()?;
    let bucket = Bucket::new(&transport, hosts.r2_endpoint(&settings.account_id), settings, &creds);
    let mut out = Vec::new();
    let listed = bucket.first()?;
    let rule = "the bucket > Settings > Object Lifecycle Rules: delete objects 1 day after upload";
    let warning = match bucket.lifecycle() {
        r2::Lifecycle::Expires(days) => {
            out.push(("lifecycle", "expires".into()));
            out.push(("lifecycle_days", days.into()));
            None
        }
        r2::Lifecycle::None => {
            out.push(("lifecycle", "none".into()));
            Some(json!({
                "code": "no-lifecycle-rule",
                "message": format!(
                    "no lifecycle rule deletes objects under {}: each video stays public until someone deletes \
                     it ({rule})",
                    r2::KEY_PREFIX
                ),
            }))
        }
        r2::Lifecycle::Unreadable(why) => {
            out.push(("lifecycle", "unreadable".into()));
            Some(json!({
                "code": "lifecycle-unreadable",
                "message": format!(
                    "the token cannot read the bucket's lifecycle rules ({why}); check in the dashboard that \
                     {rule}"
                ),
            }))
        }
    };
    if let Some(w) = warning {
        out.push(("warnings", json!([w])));
    }
    if let Some((key, size)) = listed {
        let url = r2::public_url(settings, &key);
        out.push(("public_checked", url.clone().into()));
        r2::check_public(&transport, &hosts.public(&url), &url, size)?;
        out.push(("public_ok", true.into()));
    }
    Ok(out)
}

/// No R2 token in the vault: exit 3, naming the command that stores one.
pub fn no_token() -> CliError {
    CliError::Auth("the R2 API token is not stored".into())
        .because(Reason::NoCredential)
        .with_remedy(format!(
            "`{BIN} hosting set-r2 --access-key-id <ACCESS_KEY_ID> --stdin` with the secret access key on \
             standard input"
        ))
}

fn unset(ctx: &Ctx) -> Result<(), CliError> {
    let mut cfg = ctx.config()?;
    let had = cfg.r2.take().is_some();
    let deleted = ctx.store()?.delete(store::R2)?;
    ctx.save_config(&cfg)?;
    output::emit(
        ctx.json(),
        "hosting-unset",
        json!({"settings_removed": had, "token_deleted": deleted}),
        |_| {
            if had || deleted {
                println!("The R2 settings and its API token are removed. Threads posts need --video-url again.");
            } else {
                println!("No video hosting was set.");
            }
        },
    );
    Ok(())
}

/// An S3 access key id: letters and digits (R2's are 32 hex digits).
fn check_access_key_id(id: &str) -> Result<String, CliError> {
    let id = id.trim();
    if (16..=128).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric()) {
        Ok(id.to_string())
    } else {
        Err(CliError::Usage(
            "--access-key-id is the R2 API token's Access Key ID: letters and digits".into(),
        ))
    }
}

/// The secret access key from standard input: one line, as Cloudflare
/// shows it (64 hex digits for R2; an S3 secret's `/`, `+` and `=` too).
fn read_secret() -> Result<Secret, CliError> {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        return Err(CliError::Usage(
            "--stdin reads the secret access key from standard input; pipe it in (it is never an argument)".into(),
        ));
    }
    let raw = pk_cli_secrets::read_stdin()?;
    let s = raw.expose().trim();
    let ok = (20..=256).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '+' | '='));
    if !ok {
        return Err(CliError::Usage(
            "standard input holds no secret access key (one line of letters and digits, as Cloudflare shows it)".into(),
        ));
    }
    Ok(Secret::new(s.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_access_key_id_is_letters_and_digits() {
        assert!(check_access_key_id("0123456789abcdef0123456789abcdef").is_ok());
        assert!(check_access_key_id("short").is_err());
        assert!(check_access_key_id("abcdefabcdefabcd abcdefabcdefabcd").is_err());
    }
}
