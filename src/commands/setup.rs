//! `registration`, `accounts list`, `info`.

use pk_cli_core::info::{AuthInfo, CliInfo};
use pk_cli_core::{output, CliError};
use serde_json::{json, Value};

use super::sources::Signed;
use super::{to_json, Ctx};
use crate::app;
use crate::dto::Account;
use crate::platform::Platform;
use crate::{graph, BIN, REPO};

pub fn registration(ctx: &Ctx) -> Result<(), CliError> {
    let cfg = ctx.config()?;
    let port = cfg.port();
    let redirect = cfg.redirect_page().to_string();
    let fb_scopes: Vec<Value> = app::FACEBOOK_SCOPES
        .iter()
        .map(|s| json!({"permission": s.name, "for": s.for_what}))
        .collect();
    let th_scopes: Vec<Value> = app::THREADS_SCOPES
        .iter()
        .map(|s| json!({"permission": s.name, "for": s.for_what}))
        .collect();
    let steps = app::owner_steps(&redirect, port);
    output::emit(
        ctx.json(),
        "registration",
        json!({
            "dashboard": app::DASHBOARD,
            "redirect_uri": redirect,
            "listener": format!("http://127.0.0.1:{port}/callback"),
            "facebook_permissions": fb_scopes,
            "threads_permissions": th_scopes,
            "app_configured": cfg.app_id.is_some(),
            "threads_app_configured": cfg.threads_app_id.is_some(),
            "steps": steps,
        }),
        |v| {
            println!("Set up meta's Meta app ({}):", app::DASHBOARD);
            for (i, s) in v["steps"].as_array().into_iter().flatten().enumerate() {
                println!("{}. {}", i + 1, s.as_str().unwrap_or(""));
            }
            println!("\nPermissions meta asks for at sign-in:");
            for s in app::FACEBOOK_SCOPES.iter().chain(app::THREADS_SCOPES) {
                println!("  {}: {}", s.name, s.for_what);
            }
        },
    );
    Ok(())
}

pub fn accounts(ctx: &Ctx) -> Result<(), CliError> {
    let signed = Signed::open(ctx)?;
    let platforms = super::posts::chosen(ctx, &signed)?;
    let mut items = Vec::new();
    let mut warnings: Vec<(String, String)> = Vec::new();
    for p in &platforms {
        match account(&signed, *p) {
            Ok(v) => items.push(v),
            Err(e) if platforms.len() == 1 || graph::is_blocked(&e) => return Err(e),
            Err(e) => warnings.push(("platform-failed".into(), format!("{}: {}", p.title(), e.message()))),
        }
    }
    let mut page = pk_cli_core::Paged::new("account", items);
    for (code, msg) in warnings {
        page.warn(code, msg);
    }
    output::emit(ctx.json(), "account-list", to_json(&page)?, |v| {
        output::table(&output::table_view(
            &output::rows_of(v, "items"),
            &[
                "platform",
                "id",
                "handle",
                "name",
                "followers",
                "following",
                "posts",
                "url",
            ],
        ));
        for w in output::rows_of(v, "warnings") {
            eprintln!("warning: {}", w["message"].as_str().unwrap_or(""));
        }
    });
    Ok(())
}

/// One account as social/v1's `account/v1`: the three counts always
/// present, `null` when the platform does not report one.
fn account(signed: &Signed, p: Platform) -> Result<Value, CliError> {
    let shaped = |id: &str, name: Option<&str>, handle: Option<&str>, url: Option<String>, counts: [&Value; 3]| {
        let mut a = Account::new(p.name(), id, name.or(handle).unwrap_or(id));
        a.handle = handle.map(str::to_string);
        a.url = url;
        a.followers = counts[0].as_u64();
        a.following = counts[1].as_u64();
        a.posts = counts[2].as_u64();
        to_json(&a)
    };
    match p {
        Platform::Facebook => {
            let (api, s) = signed.graph_page_api()?;
            let f = "id,name,username,link,followers_count".to_string();
            let page = api.get(&format!("/{}", s.page_id), &[("fields", f)])?;
            let url = page["link"].as_str().map(str::to_string);
            shaped(
                &s.page_id,
                page["name"].as_str().or(Some(&s.page_name)),
                page["username"].as_str(),
                url,
                [&page["followers_count"], &Value::Null, &Value::Null],
            )
        }
        Platform::Instagram => {
            let (api, s) = signed.graph_page_api()?;
            let ig = signed.ig_user(&s)?;
            let f = "id,username,name,followers_count,follows_count,media_count".to_string();
            let me = api.get(&format!("/{ig}"), &[("fields", f)])?;
            let handle = me["username"].as_str().or(s.ig_username.as_deref()).map(str::to_string);
            let url = handle.as_ref().map(|u| format!("https://www.instagram.com/{u}/"));
            shaped(
                &ig,
                me["name"].as_str(),
                handle.as_deref(),
                url,
                [&me["followers_count"], &me["follows_count"], &me["media_count"]],
            )
        }
        Platform::Threads => {
            let (api, s) = signed.threads_api()?;
            let me = api.get("/me", &[("fields", "id,username,name".to_string())])?;
            let handle = me["username"].as_str().map(str::to_string).or(s.username.clone());
            let url = handle.as_ref().map(|u| format!("https://www.threads.com/@{u}"));
            // Followers come from the profile's insights; a sign-in without
            // threads_manage_insights reads none, which is not an error.
            let insights = api.get("/me/threads_insights", &[("metric", "followers_count".to_string())]);
            let followers = graph::unless_blocked(insights)?
                .and_then(|v| crate::instagram::metric(&v, "followers_count"))
                .map(Value::from)
                .unwrap_or(Value::Null);
            shaped(
                &s.user_id,
                me["name"].as_str(),
                handle.as_deref(),
                url,
                [&followers, &Value::Null, &Value::Null],
            )
        }
    }
}

/// An object without its null members: the family omits what it does not know.
pub fn strip_nulls(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.into_iter().filter(|(_, v)| !v.is_null()).collect()),
        other => other,
    }
}

pub fn info(ctx: &Ctx) -> Result<(), CliError> {
    let info = CliInfo::new(
        BIN,
        env!("CARGO_PKG_VERSION"),
        &format!("https://github.com/{REPO}"),
        AuthInfo {
            required: true,
            method: "browser-session".into(),
            login_hint: Some(format!(
                "{BIN} registration; {BIN} auth set-app --app-id <ID> --stdin; \
                 {BIN} auth set-app --threads --app-id <ID> --stdin; {BIN} auth login"
            )),
        },
        &["auth", "accounts", "posts", "comments", "api", "config", "hosting"],
    )
    .with_profiles(&[pk_cli_social::PROFILE])
    .with_build(pk_cli_core::build_info!());
    let mut v = to_json(&info)?;
    // Whether this install has its app. A config that does not read has
    // none: `info` still answers, and says why.
    let cfg = ctx.config().unwrap_or_else(|e| {
        eprintln!("warning: the config does not read: {}", e.message());
        crate::config::Config::default()
    });
    v["app_configured"] = cfg.app_id.is_some().into();
    v["threads_app_configured"] = cfg.threads_app_id.is_some().into();
    v["hosting_configured"] = cfg.r2.is_some().into();
    v["platforms"] = json!(["instagram", "facebook", "threads"]);
    output::json(&v);
    Ok(())
}
