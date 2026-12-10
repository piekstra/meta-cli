//! `meta api <METHOD> <PATH> [--data JSON]`: one request to the Graph API
//! (or with --threads the Threads API) as the signed-in account. The path is
//! relative to the API's versioned root, so the token never travels to
//! another host.

use pk_cli_core::transport::HttpRequest;
use pk_cli_core::{confirm, output, CliError};
use serde_json::Value;

use super::sources::Signed;
use super::Ctx;
use crate::cli::ApiCmd;

pub fn run(ctx: &Ctx, a: &ApiCmd) -> Result<(), CliError> {
    let method = a.api.parsed_method()?.as_str().to_string();
    let body = a.api.parsed_body()?;
    if !a.api.path.starts_with('/') {
        return Err(CliError::Usage(
            "the path starts with `/` and is relative to the API's versioned root (`/me/accounts`)".into(),
        ));
    }
    if method != "GET" {
        confirm::gate(&ctx.common, a.force, &format!("Send {method} {}?", a.api.path))?;
    }
    let signed = Signed::open(ctx)?;
    let api = if a.threads {
        signed.threads_api()?.0
    } else if a.user_token {
        signed.graph_user_api()?
    } else {
        signed.graph_page_api()?.0
    };
    let url = api.url(&a.api.path);
    let text = body.as_ref().map(Value::to_string);
    let resp = api.send(|| {
        let r = HttpRequest::new(method.clone(), url.clone());
        match &text {
            Some(t) => r.header("Content-Type", "application/json").body(t.clone()),
            None => r,
        }
    })?;
    match serde_json::from_str::<Value>(&resp.body) {
        Ok(v) => output::json(&v),
        Err(_) => println!("{}", resp.body),
    }
    Ok(())
}
