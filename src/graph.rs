//! Meta's Graph API (graph.facebook.com) and the Threads API
//! (graph.threads.com), which share one shape: a JSON object per answer,
//! lists as `{"data": [...], "paging": {"cursors": {"after"}}}`, and errors
//! as `{"error": {"message", "type", "code", "error_subcode", "fbtrace_id"}}`.
//!
//! The access token travels in the `Authorization` header, never in a URL,
//! so no address meta prints or quotes in an error carries it. A list's next
//! page is read with its `after` cursor on our own path, never by following
//! the `paging.next` address Meta sends.

use std::time::Duration;

use pk_cli_core::transport::{percent_encode, HttpRequest, HttpResponse, Transport};
use pk_cli_core::{block_on, CliError, Reason};
use serde_json::Value;

use crate::{app, now, sigv4, BIN, CMD};

/// How many times one request is tried on a transient answer.
const ATTEMPTS: u32 = 3;

/// The longest a `Retry-After` is honored before giving up.
const MAX_WAIT: Duration = Duration::from_secs(30);

/// A list read stops after this many pages, whatever `limit` asks.
pub const MAX_PAGES: usize = 20;

/// Meta's reason when an account has used up a rate limit.
pub const RATE_LIMITED: Reason = Reason::Provider("rate_limited");

/// Meta's reason when a write breaks a rule of the platform's (a caption
/// too long, a video it will not take, a publishing limit reached).
pub const REFUSED: Reason = Reason::Provider("refused");

/// Meta's reason when it has blocked API access until the account's owner
/// confirms something with it. Nothing meta does lifts it, and every call made
/// meanwhile is one more from a blocked account.
pub const ACCESS_BLOCKED: Reason = Reason::Provider("access_blocked");

/// The subcode of "API access blocked."
const BLOCKED_SUBCODE: i64 = 5_258_005;

/// A block's two wordings, in lower case. The second comes with code 200 and
/// no subcode, as a missing permission does, so only its words tell it apart.
const BLOCKED_WORDS: [&str; 2] = ["api access blocked", "cannot call api for app"];

/// Which API, for the messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Graph,
    Threads,
}

impl Which {
    pub fn name(self) -> &'static str {
        match self {
            Which::Graph => "the Graph API",
            Which::Threads => "the Threads API",
        }
    }
}

/// One API with one token, for a run of requests.
pub struct Api<'a, T: Transport> {
    transport: &'a T,
    /// `https://graph.facebook.com/v24.0`, or a test server's root.
    base: String,
    token: String,
    which: Which,
    /// How a wait between tries is spent; the tests pass one that returns.
    pub sleep: fn(Duration),
}

impl<'a, T: Transport> Api<'a, T> {
    pub fn new(transport: &'a T, base: impl Into<String>, token: impl Into<String>, which: Which) -> Self {
        Api {
            transport,
            base: base.into().trim_end_matches('/').to_string(),
            token: token.into(),
            which,
            sleep: std::thread::sleep,
        }
    }

    pub fn which(&self) -> Which {
        self.which
    }

    pub fn transport(&self) -> &T {
        self.transport
    }

    /// `path` under the API's root (`/me/accounts`).
    pub fn url(&self, path: &str) -> String {
        format!("{}/{}", self.base, path.trim_start_matches('/'))
    }

    /// One request with the token, retried on Meta's transient answers.
    /// Answers the raw response when it is a success; an error is mapped.
    pub fn send(&self, build: impl Fn() -> HttpRequest) -> Result<HttpResponse, CliError> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let req = build()
                .header("Authorization", format!("Bearer {}", self.token))
                .header("Accept", "application/json")
                .user_agent(BIN, env!("CARGO_PKG_VERSION"));
            let resp = block_on(self.transport.send(req))?;
            if resp.is_success() {
                // Meta has answered errors with a 200 before; read the body.
                if let Ok(v) = serde_json::from_str::<Value>(&resp.body) {
                    if v.get("error").is_some_and(Value::is_object) {
                        return Err(error_from(self.which, resp.status, &v));
                    }
                }
                return Ok(resp);
            }
            if attempt < ATTEMPTS && transient(&resp) {
                let wait = resp
                    .retry_after(now() as i64)
                    .unwrap_or(Duration::from_secs(1 << attempt));
                if wait > MAX_WAIT {
                    return Err(api_error(self.which, &resp));
                }
                (self.sleep)(wait);
                continue;
            }
            return Err(api_error(self.which, &resp));
        }
    }

    /// The JSON of a GET.
    pub fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, CliError> {
        let url = self.url(path);
        let resp = self.send(|| HttpRequest::get(url.clone()).query(query))?;
        parse(self.which, &resp)
    }

    /// The JSON of a form POST.
    pub fn post(&self, path: &str, form: &[(&str, String)]) -> Result<Value, CliError> {
        let url = self.url(path);
        let body = form_body(form);
        let resp = self.send(|| {
            HttpRequest::new("POST", url.clone())
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(body.clone())
        })?;
        parse(self.which, &resp)
    }

    /// The JSON of a DELETE. A try that failed may still have deleted it, so
    /// an error here does not say the object is there.
    pub fn delete(&self, path: &str) -> Result<Value, CliError> {
        let url = self.url(path);
        let resp = self.send(|| HttpRequest::new("DELETE", url.clone()))?;
        parse(self.which, &resp)
    }

    /// Every item of a list, following `after` cursors until `limit` items or
    /// [`MAX_PAGES`] pages. The bool says whether more were left unread.
    pub fn list(&self, path: &str, query: &[(&str, String)], limit: usize) -> Result<(Vec<Value>, bool), CliError> {
        let mut items = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut q: Vec<(&str, String)> = query.to_vec();
            if let Some(a) = &after {
                q.push(("after", a.clone()));
            }
            let page = self.get(path, &q)?;
            let data = page["data"]
                .as_array()
                .ok_or_else(|| CliError::Upstream(format!("{} answered a list without `data`", self.which.name())))?;
            items.extend(data.iter().cloned());
            let next = page["paging"]["cursors"]["after"]
                .as_str()
                .filter(|_| page["paging"]["next"].is_string())
                .map(str::to_string);
            if items.len() >= limit {
                let more = items.len() > limit || next.is_some();
                items.truncate(limit);
                return Ok((items, more));
            }
            match next {
                Some(n) if !data.is_empty() => after = Some(n),
                _ => return Ok((items, false)),
            }
        }
        Ok((items, true))
    }
}

fn transient(resp: &HttpResponse) -> bool {
    if matches!(resp.status, 429 | 500 | 502 | 503 | 504) {
        let v: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
        if says_blocked(&v) {
            return false;
        }
        // A rate limit is not over in seconds; only a Retry-After says so.
        let code = v["error"]["code"].as_i64().unwrap_or(0);
        let transient_flag = v["error"]["is_transient"].as_bool().unwrap_or(false);
        return !is_rate_limit(code) || transient_flag || resp.header_value("Retry-After").is_some();
    }
    false
}

/// A form body, each value percent-encoded.
pub fn form_body(form: &[(&str, String)]) -> String {
    form.iter()
        .map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// A success's JSON; a body that is not JSON is a changed API, exit 5.
pub fn parse(which: Which, resp: &HttpResponse) -> Result<Value, CliError> {
    serde_json::from_str(&resp.body).map_err(|_| {
        CliError::Upstream(format!(
            "{} answered {} with a body that is not JSON",
            which.name(),
            resp.status
        ))
    })
}

/// An error status, mapped. The message quotes Meta's code and message,
/// never the rest of the body.
pub fn api_error(which: Which, resp: &HttpResponse) -> CliError {
    let v: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
    let mut e = error_from(which, resp.status, &v);
    if !is_blocked(&e) && (resp.status == 429 || resp.status >= 500) {
        if let Some(w) = resp.retry_after(now() as i64) {
            e = e.with_remedy(format!("try again in {}s", w.as_secs()));
        }
    }
    e
}

/// Meta's text as meta quotes it. It may quote the address of a video it was
/// given, and a signed link there is a credential.
fn printable(s: &str) -> String {
    sigv4::redact(s).chars().filter(|c| !c.is_control()).take(300).collect()
}

/// Meta's rate-limit codes: app (4), user (17), page (32), a custom limit
/// (613), and the business use case limits (80001 to 80014).
pub fn is_rate_limit(code: i64) -> bool {
    matches!(code, 4 | 17 | 32 | 613) || (80001..=80014).contains(&code)
}

/// Whether an answer of Meta's says that it blocks API access: by its
/// subcode, by its words in any of the error shapes, or as a token whose user
/// has to confirm something on Facebook first (code 190, subcodes 459 and 464).
pub fn says_blocked(v: &Value) -> bool {
    let err = &v["error"];
    let sub = err["error_subcode"].as_i64();
    let confirm = err["code"].as_i64() == Some(190) && matches!(sub, Some(459 | 464));
    let said = [
        &err["message"],
        &err["error_user_msg"],
        &v["error_message"],
        &v["debug_info"]["message"],
    ];
    sub == Some(BLOCKED_SUBCODE)
        || confirm
        || said.iter().filter_map(|m| m.as_str()).any(|m| {
            let m = m.to_lowercase();
            BLOCKED_WORDS.iter().any(|w| m.contains(w))
        })
}

/// The error for such an answer, `what` being what Meta said.
pub fn access_blocked(what: &str) -> CliError {
    CliError::Auth(format!("Meta has blocked API access: {what}"))
        .because(ACCESS_BLOCKED)
        .with_remedy(format!(
            "do not retry or sign in again: open Facebook and {}, and confirm whatever they ask for",
            app::DASHBOARD
        ))
}

/// Whether a failure is that block, which ends the command it happens in:
/// another call, to any of the three platforms, is one more while blocked.
pub fn is_blocked(e: &CliError) -> bool {
    e.reason() == Some(ACCESS_BLOCKED)
}

/// A read the command can do without: `None` when it failed, and the error
/// when Meta has blocked access.
pub fn unless_blocked<T>(read: Result<T, CliError>) -> Result<Option<T>, CliError> {
    match read {
        Ok(v) => Ok(Some(v)),
        Err(e) if is_blocked(&e) => Err(e),
        Err(_) => Ok(None),
    }
}

/// Meta's error object as one of the family's errors.
pub fn error_from(which: Which, status: u16, v: &Value) -> CliError {
    let err = &v["error"];
    let code = err["code"].as_i64();
    let sub = err["error_subcode"].as_i64();
    let msg = err["error_user_msg"]
        .as_str()
        .or_else(|| err["message"].as_str())
        .map(printable);
    let mut what = format!("{} answered {status}", which.name());
    match (code, sub) {
        (Some(c), Some(s)) => what.push_str(&format!(" (code {c}, subcode {s})")),
        (Some(c), None) => what.push_str(&format!(" (code {c})")),
        _ => {}
    }
    if let Some(m) = msg {
        what.push_str(&format!(": {m}"));
    }
    if says_blocked(v) {
        return access_blocked(&what);
    }
    let login = format!("`{CMD} auth login`");
    match code.unwrap_or(0) {
        // An expired, revoked or changed token, or a session the user ended.
        190 | 102 => CliError::Auth(what)
            .because(Reason::CredentialRefused)
            .with_remedy(login),
        // A permission the sign-in does not hold, or an app the account has
        // not allowed.
        10 | 200..=299 => CliError::Auth(what).because(Reason::Forbidden).with_remedy(format!(
            "{login} and allow every permission it asks for (`{BIN} registration` lists them)"
        )),
        c if is_rate_limit(c) => CliError::Upstream(what)
            .because(RATE_LIMITED)
            .with_remedy("wait and try again; Meta's limits reset within an hour"),
        // "Unsupported get request": no such object, or not one this token reaches.
        100 if sub == Some(33) => CliError::NotFound(what),
        _ if status == 404 => CliError::NotFound(what),
        _ if status == 401 => CliError::Auth(what)
            .because(Reason::CredentialRefused)
            .with_remedy(format!("`{CMD} auth login`")),
        100 | 9004 | 9007 | 2207001..=2207999 | 368 => CliError::Upstream(what).because(REFUSED),
        _ if status == 400 => CliError::Upstream(what).because(Reason::BadRequest),
        _ => CliError::Upstream(what),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(status: u16, body: &str) -> CliError {
        api_error(Which::Graph, &HttpResponse::new(status, body))
    }

    #[test]
    fn errors_map_onto_exit_codes() {
        let expired = include_str!("../tests/fixtures/graph/error-expired-token.json");
        let e = err(400, expired);
        assert_eq!(e.exit_code(), 3);
        assert!(e.message().contains("code 190"), "{}", e.message());
        let perm = r#"{"error":{"message":"(#10) Application does not have permission for this action","type":"OAuthException","code":10}}"#;
        assert_eq!(err(403, perm).reason(), Some(Reason::Forbidden));
        let rate = r#"{"error":{"message":"(#4) Application request limit reached","type":"OAuthException","code":4}}"#;
        let e = err(400, rate);
        assert_eq!((e.exit_code(), e.reason()), (5, Some(RATE_LIMITED)));
        let gone = r#"{"error":{"message":"Unsupported get request.","type":"GraphMethodException","code":100,"error_subcode":33}}"#;
        assert_eq!(err(400, gone).exit_code(), 4);
        assert_eq!(err(500, "<html>").exit_code(), 5);
        assert_eq!(err(404, "").exit_code(), 4);
    }

    /// Answers everything with one response, and counts the requests.
    struct One(HttpResponse, std::sync::atomic::AtomicUsize);

    impl One {
        fn new(status: u16, body: &str) -> One {
            One(HttpResponse::new(status, body), Default::default())
        }
    }

    impl Transport for One {
        async fn send(&self, _r: HttpRequest) -> Result<HttpResponse, CliError> {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(self.0.clone())
        }
    }

    #[test]
    fn an_error_inside_a_200_is_an_error() {
        let t = One::new(
            200,
            r#"{"error":{"message":"Invalid OAuth access token","type":"OAuthException","code":190}}"#,
        );
        let api = Api::new(&t, "http://127.0.0.1:9/v24.0", "synthetic-token", Which::Graph);
        assert_eq!(api.get("/me", &[]).unwrap_err().exit_code(), 3);
    }

    #[test]
    fn a_block_is_told_from_a_missing_permission() {
        let threads = include_str!("../tests/fixtures/threads/error-access-blocked.json");
        let facebook = include_str!("../tests/fixtures/graph/error-access-blocked.json");
        let subcode_only =
            r#"{"error":{"message":"Blocked.","type":"OAuthException","code":200,"error_subcode":5258005}}"#;
        let shown = r#"{"error":{"message":"x","error_user_msg":"API access blocked.","code":200}}"#;
        let checkpoint = r#"{"error":{"message":"x","type":"OAuthException","code":190,"error_subcode":459}}"#;
        let unconfirmed = r#"{"error":{"message":"x","type":"OAuthException","code":190,"error_subcode":464}}"#;
        for body in [threads, facebook, subcode_only, shown, checkpoint, unconfirmed] {
            let e = err(400, body);
            assert_eq!((e.exit_code(), e.reason()), (3, Some(ACCESS_BLOCKED)), "{body}");
            let said = e.to_string();
            assert!(
                said.contains("open Facebook") && said.contains(app::DASHBOARD),
                "{said}"
            );
            assert!(!said.contains("auth login"), "{said}");
        }
        let permission = r#"{"error":{"message":"(#200) Requires pages_manage_posts permission","type":"OAuthException","code":200}}"#;
        assert_eq!(err(400, permission).reason(), Some(Reason::Forbidden));
        let expired = include_str!("../tests/fixtures/graph/error-expired-token.json");
        assert_eq!(err(400, expired).reason(), Some(Reason::CredentialRefused));
    }

    #[test]
    fn a_block_is_asked_about_once_whatever_its_status() {
        let body = include_str!("../tests/fixtures/threads/error-access-blocked.json");
        for status in [200, 400, 403, 429, 503] {
            let mut resp = HttpResponse::new(status, body);
            resp.headers.push(("Retry-After".into(), "1".into()));
            let t = One(resp, Default::default());
            let mut api = Api::new(&t, "http://127.0.0.1:9/v1.0", "synthetic-token", Which::Threads);
            api.sleep = |_| {};
            let e = api.get("/me", &[]).unwrap_err();
            assert!(is_blocked(&e), "{status}: {e}");
            assert!(e.remedy().unwrap().contains("open Facebook"), "{status}: {e}");
            assert_eq!(t.1.into_inner(), 1, "{status}");
        }
    }

    #[test]
    fn a_form_body_is_encoded() {
        assert_eq!(
            form_body(&[("message", "a b&c".into()), ("x", "é".into())]),
            "message=a%20b%26c&x=%C3%A9"
        );
    }
}
