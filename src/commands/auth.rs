//! `meta auth login|status|logout|set-app|key`.
//!
//! Two sign-ins, each a consent page in the browser and an authorization code
//! sent back to a listener on this machine:
//!
//! - Facebook Login: a short-lived user token, exchanged for a long-lived
//!   one (about 60 days), then the Page's own token from `/me/accounts`,
//!   which does not expire. The Page token reaches the Instagram account
//!   linked to the Page too.
//! - Threads: its own app id and secret, its own host; a short-lived token
//!   exchanged for a long-lived one that `sources` renews before it lapses.
//!
//! Meta checks the redirect exactly and Threads takes no `localhost`, so both
//! redirect to an https page (`site/callback.html`) that sends the browser on
//! to the listener with the answer's query unchanged.

use std::time::Duration;

use pk_cli_auth::oauth::{self, AuthorizationCodeFlow, ClientAuth, TokenRequest, TokenResponse};
use pk_cli_auth::refresh_lock::RefreshLock;
use pk_cli_core::transport::{HttpRequest, HttpResponse, Transport};
use pk_cli_core::{block_on, output, CliError, Reason};
use pk_cli_http::BlockingTransport;
use pk_cli_secrets::Secret;
use serde_json::{json, Map, Value};

use super::record::store_and_record;
use super::setup::strip_nulls;
use super::sources::Signed;
use super::{Ctx, Hosts};
use crate::app::{self, FACEBOOK_SCOPES, THREADS_SCOPES};
use crate::cli::{AuthCmd, LoginArgs, LogoutArgs, Service, SetAppArgs, StatusArgs};
use crate::config::{self, Config};
use crate::graph::{self, Api, Which};
use crate::store::{self, FacebookSession, Store, ThreadsSession};
use crate::{now, time, BIN, CMD};

pub fn run(ctx: &Ctx, cmd: &AuthCmd) -> Result<(), CliError> {
    match cmd {
        AuthCmd::Login(a) => login(ctx, a),
        AuthCmd::Status(a) => status(ctx, a),
        AuthCmd::Logout(a) => logout(ctx, a),
        AuthCmd::SetApp(a) => set_app(ctx, a),
        AuthCmd::Key(a) => {
            let code = ctx.store()?.vault().check_key(a)?.emit(ctx.json());
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
    }
}

/// What one login run holds.
struct Run<'a> {
    ctx: &'a Ctx,
    args: &'a LoginArgs,
    transport: BlockingTransport,
    store: Store,
    lock: RefreshLock,
    hosts: Hosts,
    cfg: Config,
}

impl Run<'_> {
    /// Store a sign-in and record its accounts, or neither.
    fn keep(
        &self,
        name: &str,
        put: impl FnOnce() -> Result<(), CliError>,
        record: impl FnOnce(&mut Config) -> Result<(), CliError>,
    ) -> Result<(), CliError> {
        store_and_record(self.ctx, &self.store, &self.lock, name, true, put, record)
    }
}

fn login(ctx: &Ctx, a: &LoginArgs) -> Result<(), CliError> {
    if a.timeout == 0 || a.timeout > 60 {
        return Err(CliError::Usage("--timeout is 1 to 60 minutes".into()));
    }
    if a.page.as_deref().is_some_and(|p| p.trim().is_empty()) {
        return Err(CliError::Usage("--page is empty".into()));
    }
    let services = match a.only {
        Some(s) => vec![s],
        None => vec![Service::Facebook, Service::Threads],
    };
    let cfg = ctx.config()?;
    for s in &services {
        let (id, flag) = match s {
            Service::Facebook => (&cfg.app_id, ""),
            Service::Threads => (&cfg.threads_app_id, " --threads"),
        };
        if id.is_none() {
            return Err(
                CliError::Usage(format!("the {} app id is not set", service_name(*s))).with_remedy(format!(
                    "`{CMD} auth set-app{flag} --app-id <ID> --stdin` (`{BIN} registration` says where)"
                )),
            );
        }
    }
    let lock = ctx.lock()?;
    lock.before_signin()?;
    let run = Run {
        ctx,
        args: a,
        transport: BlockingTransport::new()?,
        store: ctx.store()?,
        lock,
        hosts: ctx.hosts(&cfg),
        cfg,
    };
    let mut out = Map::new();
    out.insert("schema".into(), "auth-login/v1".into());
    out.insert("stored".into(), true.into());
    out.insert("verified".into(), true.into());
    for (i, s) in services.iter().enumerate() {
        let done = match s {
            Service::Facebook => run.facebook(),
            Service::Threads => run.threads(),
        };
        match done {
            Ok(v) => {
                out.insert(service_key(*s).into(), v);
            }
            Err(e) => {
                if i > 0 {
                    let again = if graph::is_blocked(&e) {
                        String::new()
                    } else {
                        format!(" `{CMD} auth login --only threads` tries it again.")
                    };
                    ctx.note(format!("The Facebook sign-in is stored; Threads failed.{again}"));
                }
                return Err(e);
            }
        }
    }
    let v = Value::Object(out);
    if ctx.json() {
        output::json(&v);
    } else {
        if let Some(f) = v.get("facebook") {
            println!(
                "Facebook: signed in to the Page {} ({}).",
                s(f, "page_name"),
                s(f, "page_id")
            );
            match f["instagram_username"].as_str() {
                Some(u) => println!("Instagram: @{u} ({}), through the Page.", s(f, "instagram_id")),
                None => println!("Instagram: the Page has no Instagram professional account linked to it."),
            }
        }
        if let Some(t) = v.get("threads") {
            println!("Threads: signed in as @{} ({}).", s(t, "username"), s(t, "user_id"));
        }
    }
    Ok(())
}

fn s<'v>(v: &'v Value, k: &str) -> &'v str {
    v[k].as_str().unwrap_or("-")
}

fn service_name(s: Service) -> &'static str {
    match s {
        Service::Facebook => "Meta",
        Service::Threads => "Threads",
    }
}

fn service_key(s: Service) -> &'static str {
    match s {
        Service::Facebook => "facebook",
        Service::Threads => "threads",
    }
}

impl Run<'_> {
    fn app_secret(&self, name: &str, threads: bool) -> Result<Secret, CliError> {
        self.store.secret(name)?.ok_or_else(|| {
            let flag = if threads { " --threads" } else { "" };
            CliError::Auth(format!(
                "the {} app secret is not stored",
                if threads { "Threads" } else { "Meta" }
            ))
            .because(Reason::NoCredential)
            .with_remedy(format!(
                "`{CMD} auth set-app{flag} --stdin` with the secret on standard input"
            ))
        })
    }

    /// The browser step: the consent page, and the code it sends back.
    fn authorize(
        &self,
        flow: AuthorizationCodeFlow,
        who: &str,
    ) -> Result<(oauth::PendingAuthorization, Secret), CliError> {
        let pending = flow.start()?;
        let opened = !self.args.no_browser && !store::hermetic() && oauth::open_browser(pending.url());
        if opened {
            self.ctx.note(format!(
                "Sign in to {who} in the browser and allow meta. Waiting up to {} minutes.",
                self.args.timeout
            ));
        } else {
            // The address carries no secret: the code it leads to is useless
            // without the app secret and this process's PKCE verifier.
            eprintln!("Open this address to sign in to {who}:\n{}", pending.url());
        }
        let code = pending.wait_for_code_with(Duration::from_secs(self.args.timeout * 60), |reason| {
            eprintln!("{reason}. Still waiting; press Ctrl-C to start again.")
        })?;
        Ok((pending, code))
    }

    fn flow(&self, endpoint: &str, client_id: &str) -> AuthorizationCodeFlow {
        AuthorizationCodeFlow::new(BIN, endpoint, client_id)
            .port(self.cfg.port())
            .redirect_uri(self.cfg.redirect_page())
    }

    fn facebook(&self) -> Result<Value, CliError> {
        let app_id = self.cfg.app_id.clone().unwrap_or_default();
        let secret = self.app_secret(store::APP_SECRET, false)?;
        let mut flow = self.flow(&self.hosts.facebook_dialog, &app_id);
        flow = match &self.cfg.config_id {
            // Facebook Login for Business: the configuration names the permissions.
            Some(id) => flow.param("config_id", id),
            None => flow.scope(app::scope_list(FACEBOOK_SCOPES)),
        };
        let (pending, code) = self.authorize(flow, "Facebook")?;
        let client = || ClientAuth::SecretPost {
            client_id: app_id.clone(),
            secret: Secret::new(secret.expose().to_string()),
        };
        let short = exchange(
            &self.transport,
            &self.hosts.graph_token,
            &client(),
            &pending.token_request(&code),
            "Facebook",
        )?;
        drop(pending);
        let long_req = TokenRequest::grant("fb_exchange_token").param("fb_exchange_token", short.access_token.expose());
        let long = exchange(
            &self.transport,
            &self.hosts.graph_token,
            &client(),
            &long_req,
            "Facebook",
        )?;
        let user_token = long.access_token.expose().to_string();
        let t = now();

        let user = Api::new(
            &self.transport,
            self.hosts.graph.clone(),
            user_token.clone(),
            Which::Graph,
        );
        let (perms, _) = user.list("/me/permissions", &[], 100)?;
        let granted: Vec<String> = perms
            .iter()
            .filter(|p| p["status"] == "granted")
            .filter_map(|p| p["permission"].as_str().map(str::to_string))
            .collect();
        let fields = "id,name,access_token,tasks,instagram_business_account{id,username}".to_string();
        let (pages, _) = user.list("/me/accounts", &[("fields", fields)], 100)?;
        let wanted = self.args.page.clone().or_else(|| self.cfg.page.clone());
        let page = choose_page(&pages, wanted.as_deref())?;
        let page_id = page["id"].as_str().unwrap_or_default().to_string();
        let page_name = page["name"].as_str().unwrap_or_default().to_string();
        let page_token = page["access_token"].as_str().filter(|t| !t.is_empty()).ok_or_else(|| {
            CliError::Auth(format!("Facebook gave no token for the Page {page_name}"))
                .because(Reason::Forbidden)
                .with_remedy("the Facebook user needs full control of the Page; then sign in again")
        })?;
        let ig_id = page["instagram_business_account"]["id"].as_str().map(str::to_string);
        let mut ig_username = page["instagram_business_account"]["username"]
            .as_str()
            .map(str::to_string);

        // Read with the new tokens before storing them, so a sign-in that
        // cannot read the Page is not kept.
        let api = Api::new(
            &self.transport,
            self.hosts.graph.clone(),
            page_token.to_string(),
            Which::Graph,
        );
        api.get(&format!("/{page_id}"), &[("fields", "id,name".into())])?;
        if let Some(ig) = &ig_id {
            let me = api.get(&format!("/{ig}"), &[("fields", "id,username".into())])?;
            ig_username = me["username"].as_str().map(str::to_string).or(ig_username);
        }

        let session = FacebookSession {
            user_token,
            user_expires_at: long.expires_in.map(|s| t + s),
            page_id: page_id.clone(),
            page_name: page_name.clone(),
            page_token: page_token.to_string(),
            ig_user_id: ig_id.clone(),
            ig_username: ig_username.clone(),
            scopes: granted.clone(),
            obtained_at: t,
        };
        let put = || self.store.set_facebook(&session);
        self.keep(store::FACEBOOK, put, |cfg| {
            same_app(&self.cfg.app_id, &cfg.app_id)?;
            cfg.page_id = Some(page_id.clone());
            cfg.page_name = Some(page_name.clone());
            cfg.ig_user_id = ig_id.clone();
            cfg.ig_username = ig_username.clone();
            Ok(())
        })?;

        let missing: Vec<&str> = FACEBOOK_SCOPES
            .iter()
            .map(|s| s.name)
            .filter(|n| !granted.iter().any(|g| g == n))
            .collect();
        if !missing.is_empty() {
            self.ctx.note(format!(
                "warning: not granted: {}. The commands that need them will fail until `{CMD} auth login --only facebook` allows them.",
                missing.join(", ")
            ));
        }
        if ig_id.is_none() {
            self.ctx
                .note("warning: the Page has no Instagram professional account linked to it");
        }
        Ok(strip_nulls(json!({
            "page_id": page_id,
            "page_name": page_name,
            "pages": pages.len(),
            "instagram_id": ig_id,
            "instagram_username": ig_username,
            "user_token_expires_at": session.user_expires_at.map(time::from_unix),
            "missing_permissions": missing,
        })))
    }

    fn threads(&self) -> Result<Value, CliError> {
        let app_id = self.cfg.threads_app_id.clone().unwrap_or_default();
        let secret = self.app_secret(store::THREADS_APP_SECRET, true)?;
        let flow = self
            .flow(&self.hosts.threads_authorize, &app_id)
            .scope(app::scope_list(THREADS_SCOPES));
        let (pending, code) = self.authorize(flow, "Threads")?;
        let client = ClientAuth::SecretPost {
            client_id: app_id.clone(),
            secret: Secret::new(secret.expose().to_string()),
        };
        let endpoint = format!("{}/oauth/access_token", self.hosts.threads_root);
        let short = exchange(
            &self.transport,
            &endpoint,
            &client,
            &pending.token_request(&code),
            "Threads",
        )?;
        drop(pending);
        // `user_id` is a JSON number above 2^53: read it as an integer, never a float.
        let user_id = match short.extra.get("user_id") {
            Some(Value::Number(n)) => n.as_u64().map(|n| n.to_string()),
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        };

        // The long-lived exchange is a GET by Meta's design; the transport
        // logs no address.
        let url = format!("{}/access_token", self.hosts.threads_root);
        let req = HttpRequest::get(url)
            .query(&[
                ("grant_type", "th_exchange_token".to_string()),
                ("client_secret", secret.expose().to_string()),
                ("access_token", short.access_token.expose().to_string()),
            ])
            .header("Accept", "application/json")
            .user_agent(BIN, env!("CARGO_PKG_VERSION"));
        let long = token_answer(block_on(self.transport.send(req))?, "Threads")?;
        let t = now();
        let token = long.access_token.expose().to_string();

        let api = Api::new(
            &self.transport,
            self.hosts.threads.clone(),
            token.clone(),
            Which::Threads,
        );
        let me = api.get("/me", &[("fields", "id,username".into())])?;
        let user_id = me["id"]
            .as_str()
            .map(str::to_string)
            .or(user_id)
            .ok_or_else(|| CliError::Upstream("Threads answered the profile read without an id".into()))?;
        let username = me["username"].as_str().map(str::to_string);
        let session = ThreadsSession {
            access_token: token,
            expires_at: long.expires_in.map(|s| t + s),
            user_id: user_id.clone(),
            username: username.clone(),
            scopes: Vec::new(),
            obtained_at: t,
        };
        let put = || self.store.set_threads(&session);
        self.keep(store::THREADS, put, |cfg| {
            same_app(&self.cfg.threads_app_id, &cfg.threads_app_id)?;
            cfg.threads_user_id = Some(user_id.clone());
            cfg.threads_username = username.clone();
            Ok(())
        })?;
        Ok(strip_nulls(json!({
            "user_id": user_id,
            "username": username,
            "expires_at": session.expires_at.map(time::from_unix),
        })))
    }
}

/// Refuse to record a sign-in made through an app the profile no longer uses.
fn same_app(used: &Option<String>, now: &Option<String>) -> Result<(), CliError> {
    if used == now {
        return Ok(());
    }
    Err(
        CliError::Other("the profile's app id was changed by another command during the sign-in".into())
            .with_remedy(format!("`{CMD} auth login` again, through the new app")),
    )
}

/// The Page to act on: the one `wanted` names (id, or name in any case),
/// the only one, or exit 2 listing them.
fn choose_page<'a>(pages: &'a [Value], wanted: Option<&str>) -> Result<&'a Value, CliError> {
    let names = || {
        pages
            .iter()
            .map(|p| {
                format!(
                    "{} ({})",
                    crate::dto::one_line(p["name"].as_str().unwrap_or("-"), 60),
                    p["id"].as_str().unwrap_or("-")
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    if pages.is_empty() {
        return Err(CliError::NotFound("the sign-in reaches no Facebook Page".into()).with_remedy(format!(
            "choose the Page on Facebook's consent page (`{CMD} auth login --only facebook`); the Facebook user needs full control of it"
        )));
    }
    if let Some(w) = wanted {
        let w = w.trim();
        return pages
            .iter()
            .find(|p| p["id"].as_str() == Some(w) || p["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(w)))
            .ok_or_else(|| {
                CliError::NotFound(format!(
                    "no Page the sign-in reaches is `{}`",
                    crate::dto::one_line(w, 60)
                ))
                .with_remedy(format!("one of: {}", names()))
            });
    }
    if pages.len() == 1 {
        return Ok(&pages[0]);
    }
    Err(CliError::Usage(format!(
        "the sign-in reaches {} Pages; say which with --page",
        pages.len()
    ))
    .with_remedy(format!("one of: {}", names())))
}

/// One grant to a token endpoint, as a form POST with the app's secret.
fn exchange(
    transport: &BlockingTransport,
    endpoint: &str,
    client: &ClientAuth,
    req: &TokenRequest,
    who: &str,
) -> Result<TokenResponse, CliError> {
    let http = req
        .to_http(endpoint, client)?
        .header("Accept", "application/json")
        .user_agent(BIN, env!("CARGO_PKG_VERSION"));
    token_answer(block_on(transport.send(http))?, who)
}

/// A token endpoint's answer. Meta writes refusals in its Graph shape
/// (`{"error": {"message", "code"}}`) or a flat one
/// (`{"error_type", "code", "error_message"}`), neither of which OAuth's
/// own error reader knows.
fn token_answer(resp: HttpResponse, who: &str) -> Result<TokenResponse, CliError> {
    let v: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
    let refused = !resp.is_success()
        || (v.get("access_token").is_none() && (v.get("error").is_some() || v.get("error_message").is_some()));
    if refused {
        return Err(token_refused(&resp, &v, who));
    }
    TokenResponse::parse(&resp.body)
}

fn token_refused(resp: &HttpResponse, v: &Value, who: &str) -> CliError {
    let msg: String = v["error"]["message"]
        .as_str()
        .or_else(|| v["error_message"].as_str())
        .or_else(|| v["error_description"].as_str())
        .or_else(|| v["error"].as_str())
        .unwrap_or("no reason given")
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    if graph::says_blocked(v) {
        return graph::access_blocked(&format!("{who} refused the sign-in ({}): {msg}", resp.status));
    }
    if resp.status >= 500 || resp.status == 429 {
        return CliError::Upstream(format!("{who} answered {} to the sign-in: {msg}", resp.status));
    }
    CliError::Auth(format!("{who} refused the sign-in ({}): {msg}", resp.status))
        .because(Reason::CredentialRefused)
        .with_remedy(format!(
            "check the app id, its secret and the redirect URI (`{BIN} registration`), then `{CMD} auth login` again"
        ))
}

fn status(ctx: &Ctx, a: &StatusArgs) -> Result<(), CliError> {
    let cfg = ctx.config()?;
    let store = ctx.store()?;
    let fb = store.has(store::FACEBOOK)?;
    let th = store.has(store::THREADS)?;
    let mut platforms = vec![
        json!({"platform": "facebook", "signed_in": fb, "id": cfg.page_id, "account": cfg.page_name}),
        json!({"platform": "instagram", "signed_in": fb && cfg.ig_user_id.is_some(), "id": cfg.ig_user_id, "account": cfg.ig_username}),
        json!({"platform": "threads", "signed_in": th, "id": cfg.threads_user_id, "account": cfg.threads_username}),
    ];
    let mut code = 0;
    let mut valid = true;
    let mut first_error: Option<Value> = None;
    let mut earliest: Option<u64> = None;
    if a.check && (fb || th) {
        let signed = Signed::open(ctx)?;
        for p in platforms.iter_mut() {
            if p["signed_in"] != true {
                continue;
            }
            let checked = match p["platform"].as_str() {
                Some("facebook") => check_facebook(&signed, false),
                Some("instagram") => check_facebook(&signed, true),
                _ => check_threads(&signed),
            };
            match checked {
                Ok(expires) => {
                    p["valid"] = true.into();
                    if let Some(at) = expires {
                        p["expires_at"] = time::from_unix(at).into();
                        earliest = Some(earliest.map_or(at, |e| e.min(at)));
                    }
                }
                Err(e) => {
                    valid = false;
                    p["valid"] = false.into();
                    p["error"] = e.to_json()["error"].clone();
                    if graph::is_blocked(&e) {
                        // The one answer that matters now, over any before it.
                        code = e.exit_code();
                        first_error = Some(p["error"].clone());
                        break;
                    }
                    if code == 0 {
                        code = e.exit_code();
                        first_error = Some(p["error"].clone());
                    }
                }
            }
        }
    }
    let platforms: Vec<Value> = platforms.into_iter().map(strip_nulls).collect();
    let mut v = json!({
        "required": true,
        "authenticated": (fb || th) && valid,
        "method": "browser-session",
        "username": cfg.ig_username.clone().or(cfg.threads_username.clone()),
        "account": cfg.page_name,
        "credential_in_keychain": fb || th,
        "app_configured": cfg.app_id.is_some(),
        "app_secret_stored": store.has(store::APP_SECRET)?,
        "threads_app_configured": cfg.threads_app_id.is_some(),
        "threads_app_secret_stored": store.has(store::THREADS_APP_SECRET)?,
        "platforms": platforms,
    });
    if a.check && (fb || th) {
        v["session_valid"] = valid.into();
        v["verified"] = valid.into();
        if let Some(at) = earliest {
            v["expires_at"] = time::from_unix(at).into();
        }
        if let Some(e) = first_error {
            v["error"] = e;
        }
    }
    let v = strip_nulls(v);
    output::emit(ctx.json(), "auth-status", v, |v| {
        for p in output::rows_of(v, "platforms") {
            let name = crate::platform::Platform::ALL
                .iter()
                .find(|x| p["platform"] == x.name())
                .map(|x| x.title())
                .unwrap_or("-");
            let state = match (p["signed_in"] == true, p["valid"].as_bool()) {
                (false, _) => "not signed in".to_string(),
                (true, Some(false)) => format!("not usable: {}", p["error"]["message"].as_str().unwrap_or("-")),
                (true, Some(true)) => format!("signed in, checked ({})", p["account"].as_str().unwrap_or("-")),
                (true, None) if v.get("session_valid").is_some() => "signed in, not checked".to_string(),
                (true, None) => format!("signed in ({})", p["account"].as_str().unwrap_or("-")),
            };
            println!("{name:<10} {state}");
        }
        if v["app_configured"] != true || v["app_secret_stored"] != true {
            println!("The Meta app is not fully set (`{BIN} registration`).");
        }
        if v["threads_app_configured"] != true || v["threads_app_secret_stored"] != true {
            println!("The Threads app is not fully set (`{BIN} registration`).");
        }
    });
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

/// Read the Page (or its Instagram account) with the stored token.
fn check_facebook(signed: &Signed, instagram: bool) -> Result<Option<u64>, CliError> {
    let (api, s) = signed.graph_page_api()?;
    if instagram {
        let ig = signed.ig_user(&s)?;
        api.get(&format!("/{ig}"), &[("fields", "id".into())])?;
    } else {
        api.get(&format!("/{}", s.page_id), &[("fields", "id".into())])?;
    }
    // The Page token does not expire; the user token's date is no limit on it.
    Ok(None)
}

/// Read the Threads profile, renewing the token first when it is due.
fn check_threads(signed: &Signed) -> Result<Option<u64>, CliError> {
    let (api, _) = signed.threads_api()?;
    api.get("/me", &[("fields", "id".into())])?;
    Ok(signed.store.threads()?.and_then(|s| s.expires_at))
}

fn logout(ctx: &Ctx, a: &LogoutArgs) -> Result<(), CliError> {
    let store = ctx.store()?;
    let lock = ctx.lock()?;
    let fb = a.only.is_none_or(|s| s == Service::Facebook);
    let th = a.only.is_none_or(|s| s == Service::Threads);
    let facebook_deleted = fb && lock.forget(|| store.delete(store::FACEBOOK))?;
    let threads_deleted = th && lock.forget(|| store.delete(store::THREADS))?;
    let cleared = if a.forget { lock.forget(|| store.forget())? } else { 0 };
    forget_accounts(ctx, &store, fb, th)?;
    if a.forget && ctx.adopted {
        // The copy for a rollback names the same accounts.
        config::remove_pre_profiles(&ctx.store_cfg)?;
    }
    let key_removed = a.forget && clear_if_last(ctx, &store, &lock)?;
    output::emit(
        ctx.json(),
        "auth-logout",
        json!({
            "facebook_deleted": facebook_deleted,
            "threads_deleted": threads_deleted,
            "forgot": a.forget,
            "entries_cleared": cleared,
            "key_removed": key_removed,
        }),
        |_| {
            let said = |done: bool, what: &str| {
                if done {
                    format!("The {what} sign-in is removed.")
                } else {
                    format!("No {what} sign-in was stored.")
                }
            };
            if fb {
                println!("{}", said(facebook_deleted, "Facebook"));
            }
            if th {
                println!("{}", said(threads_deleted, "Threads"));
            }
            if a.forget {
                println!("The profile's app secrets and R2 token are removed too.");
                if key_removed {
                    println!("Nothing is left in the vault now, so its key is removed as well.");
                }
            }
        },
    );
    Ok(())
}

/// Forget the accounts of the sign-ins a logout removed, each only while its
/// sign-in is still gone: one stored again since (another `auth login`)
/// keeps the accounts it recorded. Looking reads no key.
fn forget_accounts(ctx: &Ctx, store: &Store, fb: bool, th: bool) -> Result<(), CliError> {
    ctx.update_config(|cfg| {
        if fb && !store.has(store::FACEBOOK)? {
            cfg.page_id = None;
            cfg.page_name = None;
            cfg.ig_user_id = None;
            cfg.ig_username = None;
        }
        if th && !store.has(store::THREADS)? {
            cfg.threads_user_id = None;
            cfg.threads_username = None;
        }
        Ok(())
    })
}

/// Remove the vault's key once no entry at all is left in the vault; whether
/// it did. Any file there counts, whoever's it is: a profile's, a sign-in's
/// from before profiles, one that a rename moved and never recorded, or one
/// that no longer decrypts. The count and the clear run in one hold of the
/// lock every sign-in and secret write takes, so one stored meanwhile is
/// never cleared. `hold`, not `forget`, which deletes without the lock when
/// another process has it: this reaches past the profile.
fn clear_if_last(ctx: &Ctx, store: &Store, lock: &RefreshLock) -> Result<bool, CliError> {
    let left = lock.hold(|| {
        let left = store.entries_left()?;
        if left == 0 {
            store.clear()?;
        }
        Ok(left)
    })?;
    if left > 0 && !super::profiles::anything_kept(&ctx.config_file()?, store.vault())? {
        ctx.note(format!(
            "note: the vault keeps its key, as {left} file(s) that no profile uses are still in {}; \
             with nothing there you need, remove them and run this again",
            store.vault().dir().display()
        ));
    }
    Ok(left == 0)
}

fn set_app(ctx: &Ctx, a: &SetAppArgs) -> Result<(), CliError> {
    if a.app_id.is_none() && !a.stdin {
        return Err(CliError::Usage("give --app-id, --stdin (the secret), or both".into()));
    }
    // Checked before the secret is read or stored.
    if let Some(id) = &a.app_id {
        config::check_app_id(id.trim())?;
    }
    let secret = if a.stdin { Some(read_secret()?) } else { None };
    let record = |cfg: &mut Config| {
        if let Some(id) = &a.app_id {
            cfg.set(if a.threads { "threads_app_id" } else { "app_id" }, id)?;
        }
        Ok(cfg.clone())
    };
    let cfg = match &secret {
        Some(sec) => {
            let name = if a.threads {
                store::THREADS_APP_SECRET
            } else {
                store::APP_SECRET
            };
            let store = ctx.store()?;
            let put = || store.set_secret(name, sec);
            store_and_record(ctx, &store, &ctx.lock()?, name, false, put, record)?
        }
        None => ctx.update_config(record)?,
    };
    let id = if a.threads { &cfg.threads_app_id } else { &cfg.app_id };
    output::emit(
        ctx.json(),
        "auth-set-app",
        strip_nulls(json!({
            "app": if a.threads { "threads" } else { "meta" },
            "app_id": id,
            "secret_stored": secret.is_some(),
        })),
        |v| {
            println!(
                "{} app {}{}",
                if a.threads { "Threads" } else { "Meta" },
                v["app_id"].as_str().unwrap_or("(no id yet)"),
                if v["secret_stored"] == true {
                    "; its secret is in the Keychain vault."
                } else {
                    "."
                }
            )
        },
    );
    Ok(())
}

/// The app secret from standard input: one line of letters and digits.
fn read_secret() -> Result<Secret, CliError> {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        return Err(CliError::Usage(
            "--stdin reads the secret from standard input; pipe it in (it is never an argument)".into(),
        ));
    }
    let raw = pk_cli_secrets::read_stdin()?;
    let s = raw.expose().trim();
    if s.is_empty() || s.len() > 256 || !s.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(CliError::Usage(
            "standard input holds no app secret (one line of letters and digits, as the dashboard shows it)".into(),
        ));
    }
    Ok(Secret::new(s.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::test_ctx;
    use pk_cli_auth::vault::{MemoryKeys, Vault};
    use pk_cli_config::profile::ProfileName;

    /// A config with profiles `work` and `home` in a directory of the
    /// test's own, a run as `work`, and its store.
    fn two_profiles(name: &str) -> (std::path::PathBuf, Ctx, Store) {
        let dir = std::env::temp_dir().join(format!("meta-auth-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir, "work");
        ctx.store_cfg
            .update(|c: &mut Config| {
                c.profiles.add(ProfileName::parse("work")?);
                Ok(c.profiles.add(ProfileName::parse("home")?))
            })
            .unwrap();
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault"))).for_profile(Some("work"));
        (dir, ctx, store)
    }

    /// Another `auth login` stores a sign-in between a logout's delete and
    /// its config write: the accounts it recorded stay.
    #[test]
    fn a_logout_keeps_the_accounts_of_a_sign_in_stored_since() {
        let (dir, ctx, store) = two_profiles("since");
        ctx.update_config(|c| {
            c.page_id = Some("100000000000001".into());
            c.threads_user_id = Some("100000000000002".into());
            Ok(())
        })
        .unwrap();
        store.set_secret(store::FACEBOOK, &Secret::new("synthetic")).unwrap();
        forget_accounts(&ctx, &store, true, true).unwrap();
        let cfg = ctx.config().unwrap();
        assert_eq!(cfg.page_id.as_deref(), Some("100000000000001"));
        assert_eq!(cfg.threads_user_id, None, "its sign-in is gone");
        store.delete(store::FACEBOOK).unwrap();
        forget_accounts(&ctx, &store, true, true).unwrap();
        assert_eq!(ctx.config().unwrap().page_id, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Another profile's secret stored by whoever holds the lock when the
    /// clear asks for it: seen, and kept.
    #[test]
    fn a_logout_never_clears_what_another_profile_stores_meanwhile() {
        let (dir, ctx, store) = two_profiles("clear");
        let lock = RefreshLock::at(dir.join("token-refresh.lock"));
        let home = store.clone().for_profile(Some("home"));
        let (held, holding) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| {
                lock.hold(|| {
                    held.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(300));
                    home.set_secret(store::APP_SECRET, &Secret::new("synthetic"))
                })
                .unwrap();
            });
            holding.recv().unwrap();
            assert!(!clear_if_last(&ctx, &store, &lock).unwrap());
        });
        assert!(home.has(store::APP_SECRET).unwrap());
        home.delete(store::APP_SECRET).unwrap();

        // An entry nobody points to: a rename moved it and did not commit.
        let orphan = store.clone().for_profile(Some("job"));
        orphan.set_secret(store::THREADS, &Secret::new("synthetic")).unwrap();
        assert!(!clear_if_last(&ctx, &store, &lock).unwrap());
        assert!(orphan.has(store::THREADS).unwrap());
        orphan.delete(store::THREADS).unwrap();
        assert!(clear_if_last(&ctx, &store, &lock).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_sign_in_through_an_app_since_replaced_is_refused() {
        let id = |s: &str| Some(s.to_string());
        assert!(same_app(&id("1"), &id("1")).is_ok());
        assert!(same_app(&id("1"), &id("2")).is_err());
        assert!(same_app(&id("1"), &None).is_err());
    }

    fn pages() -> Vec<Value> {
        vec![
            json!({"id": "100000000000001", "name": "Example Studio"}),
            json!({"id": "100000000000002", "name": "Another Page"}),
        ]
    }

    #[test]
    fn a_page_is_chosen_by_id_or_name_or_alone() {
        let p = pages();
        assert_eq!(
            choose_page(&p, Some("example studio")).unwrap()["id"],
            "100000000000001"
        );
        assert_eq!(
            choose_page(&p, Some("100000000000002")).unwrap()["name"],
            "Another Page"
        );
        assert_eq!(choose_page(&p, None).unwrap_err().exit_code(), 2);
        assert_eq!(choose_page(&p, Some("nope")).unwrap_err().exit_code(), 4);
        assert_eq!(choose_page(&p[..1], None).unwrap()["id"], "100000000000001");
        assert_eq!(choose_page(&[], None).unwrap_err().exit_code(), 4);
    }

    #[test]
    fn both_refusal_shapes_are_read() {
        let graph = include_str!("../../tests/fixtures/graph/oauth-code-used.json");
        let e = token_answer(HttpResponse::new(400, graph), "Facebook").err().unwrap();
        assert_eq!(e.exit_code(), 3);
        assert!(
            e.message().contains("authorization code has been used"),
            "{}",
            e.message()
        );
        let flat = include_str!("../../tests/fixtures/threads/oauth-code-used.json");
        let e = token_answer(HttpResponse::new(400, flat), "Threads").err().unwrap();
        assert_eq!(e.exit_code(), 3);
        assert!(e.message().contains("Matching code was not found"), "{}", e.message());
        assert_eq!(
            token_answer(HttpResponse::new(502, "<html>"), "Threads")
                .err()
                .unwrap()
                .exit_code(),
            5
        );
    }
}
