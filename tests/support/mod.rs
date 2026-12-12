//! What the black-box tests share: the binary, a hermetic environment for
//! it, and a stand-in for Meta's hosts and Cloudflare R2's serving the
//! invented fixtures.
//!
//! The binary runs with `META_KEYCHAIN_SERVICE` set, so it keeps its vault
//! key in a file under the test's own config directory and never reads the
//! real Keychain, and with `META_TEST_ROOT` pointing every Meta host, R2's
//! S3 endpoint (`/r2/<account>/…`) and a bucket's public address
//! (`/public/<host>/…`) at the stand-in on 127.0.0.1. No test reaches Meta
//! or Cloudflare. The stand-in's Threads fetches a video by its signed link
//! as Threads would: nothing but the link, and only while it lasts.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command as StdCommand, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use assert_cmd::Command;
use serde_json::{json, Value};

pub const APP_ID: &str = "100000000000009";
pub const APP_SECRET: &str = "syntheticappsecret0001";
pub const THREADS_APP_ID: &str = "100000000000010";
pub const THREADS_APP_SECRET: &str = "syntheticthreadssecret1";
pub const REDIRECT: &str = "https://piekstra.github.io/meta-cli/callback";
pub const PAGE: &str = "100000000000001";
pub const IG: &str = "17841400000000001";
pub const THREADS_USER: &str = "17841400000000009";
pub const R2_ACCOUNT: &str = "0123456789abcdef0123456789abcdef";
pub const R2_BUCKET: &str = "example-threads-videos";
pub const R2_PUBLIC: &str = "https://pub-fedcba9876543210fedcba9876543210.r2.dev";
pub const R2_KEY_ID: &str = "abcdef0123456789abcdef0123456789";
pub const R2_SECRET: &str = "syntheticRtwoSecretAccessKeyForTests";

/// The binary: this build's, or with `META_TEST_BIN` an installed one, so a
/// release is checked through the same commands and error paths.
pub fn bin() -> PathBuf {
    match std::env::var_os("META_TEST_BIN").filter(|v| !v.is_empty()) {
        Some(b) => std::path::absolute(&b).expect("META_TEST_BIN is a path to the binary"),
        None => assert_cmd::cargo::cargo_bin("meta"),
    }
}

/// The binary with no environment of the developer's that changes it.
pub fn command() -> Command {
    let mut c = Command::new(bin());
    for var in ["META_PLATFORM", "META_CONFIG", "META_TEST_ROOT", "META_TEST_POLL_MS"] {
        c.env_remove(var);
    }
    c.env("META_KEYCHAIN_SERVICE", "piekstra.meta.hermetic-tests");
    c
}

pub fn fixture_text(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

pub fn fixture(name: &str) -> Value {
    serde_json::from_str(&fixture_text(name)).unwrap()
}

/// One request the stand-in received.
#[derive(Clone, Debug)]
pub struct Req {
    pub method: String,
    /// The request target as sent: the path and query, still encoded.
    pub target: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub body_len: usize,
    pub bytes: Vec<u8>,
}

impl Req {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn q(&self, name: &str) -> Option<&str> {
        self.query.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// A form body's field, or a query parameter of the same name.
    pub fn form(&self, name: &str) -> Option<String> {
        self.body
            .split('&')
            .filter_map(|p| p.split_once('='))
            .find(|(n, _)| *n == name)
            .map(|(_, v)| decode(v))
            .or_else(|| self.q(name).map(str::to_string))
    }
}

fn decode(s: &str) -> String {
    let s = s.replace('+', " ");
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What the stand-in remembers, and the faults a test turns on.
#[derive(Default)]
pub struct State {
    pub requests: Vec<Req>,
    pub container_polls: usize,
    pub video_polls: usize,
    /// Replies posted: (parent comment, new id, text).
    pub replies: Vec<(String, String, String)>,
    /// A Threads reply container waiting to be published: (reply_to, text).
    pub threads_pending: Option<(String, String)>,
    pub next_id: u64,
    /// Every Graph read answers code 190.
    pub expired: bool,
    /// The Graph read whose path ends so answers code 190.
    pub expired_at: Option<String>,
    /// A request whose path contains one of these is answered as Meta
    /// answers a blocked account.
    pub blocked_at: Vec<String>,
    /// The same for every request after the first whose path contains this.
    pub blocked_after: Option<String>,
    /// The same for every request after a write.
    pub blocked_after_write: bool,
    /// Every GET after a write answers code 190.
    pub expired_after_write: bool,
    /// Threads fails to fetch the video.
    pub threads_fetch_fails: bool,
    /// The address Threads was last given for a video.
    pub threads_video: Option<String>,
    /// What Threads' errors quote after their own text: `{url}` is the
    /// video's address.
    pub threads_quotes: Option<String>,
    /// Threads refuses the container itself.
    pub threads_container_fails: bool,
    /// The upload host refuses the bytes.
    pub upload_fails: bool,
    /// The Page video is scheduled, this many seconds from now.
    pub scheduled_in: Option<i64>,
    /// The time the Page video was moved to, in Unix seconds.
    pub moved_to: Option<i64>,
    /// How a new time is answered.
    pub moving: Moving,
    /// Reads that still show the old time after a move.
    pub move_lag: usize,
    /// Another Page's id, as the one the video is from.
    pub video_from: Option<String>,
    /// How a DELETE is answered.
    pub delete: Deletion,
    /// Objects deleted.
    pub deleted: Vec<String>,
    /// Reads that still find an object after its deletion.
    pub delete_lag: usize,
    /// The R2 bucket's objects by key.
    pub objects: BTreeMap<String, Object>,
    /// The bucket's public address answers this status to everything.
    pub public_status: Option<u16>,
    /// The public address answers this status to a HEAD only.
    pub public_head_status: Option<u16>,
    /// The public address reports this length for every object.
    pub public_length: Option<usize>,
    /// R2 answers a signed link with this status.
    pub link_status: Option<u16>,
    /// R2 reports this length for every object read by a signed link.
    pub link_length: Option<usize>,
    /// R2 answers a PUT with this ETag instead of the body's MD5.
    pub put_etag: Option<String>,
    /// R2 answers a lifecycle read with this status instead of the rule in
    /// `r2/lifecycle.xml`: 404 for a bucket with none, 403 for a token that
    /// may not read it.
    pub lifecycle_status: Option<u16>,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Moving {
    #[default]
    Works,
    /// `{"success": false}`.
    SaysNo,
    /// The error Meta also gives for an object it does not have.
    Unsupported,
    /// `{"success": true}`, and the time stays.
    Ignored,
    /// A 500 with no error of Meta's, and the time stays.
    ServerError,
    /// Moved, and the answer is a 502.
    LostAnswer,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Deletion {
    #[default]
    Works,
    /// `{"success": false}`.
    SaysNo,
    /// An error, and the object stays.
    Refused,
    /// The error Meta also gives for an object it does not have.
    Unsupported,
    /// A 500 with no error of Meta's, and the object stays.
    ServerError,
    /// Deleted, and the first answer is a 502.
    LostAnswer,
}

/// An object in the stand-in's R2 bucket.
#[derive(Clone, Debug)]
pub struct Object {
    pub bytes: Vec<u8>,
    pub content_type: String,
    /// `Last-Modified`, as an HTTP date.
    pub modified: String,
    /// The ETag a HEAD reports in place of the MD5; empty for none.
    pub etag_as: Option<String>,
}

impl Object {
    /// An object of these bytes, uploaded `age_secs` ago.
    pub fn aged(bytes: Vec<u8>, age_secs: i64) -> Object {
        let at = jiff::Timestamp::now() - jiff::SignedDuration::from_secs(age_secs);
        Object {
            bytes,
            content_type: "video/mp4".into(),
            modified: http_date(at),
            etag_as: None,
        }
    }

    /// The same object, its HEAD reporting `etag` ("" for no ETag).
    pub fn etag_as(self, etag: &str) -> Object {
        Object {
            etag_as: Some(etag.into()),
            ..self
        }
    }

    /// A single-part upload's ETag: the MD5 of the bytes.
    pub fn etag(&self) -> String {
        use md5::Digest;
        meta::sigv4::hex(&md5::Md5::digest(&self.bytes))
    }
}

pub struct Server {
    pub root: String,
    pub state: Arc<Mutex<State>>,
}

impl Server {
    pub fn start() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let s = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let s = s.clone();
                std::thread::spawn(move || handle(stream, &s));
            }
        });
        Server { root, state }
    }

    pub fn requests(&self) -> Vec<Req> {
        self.state.lock().unwrap().requests.clone()
    }

    /// The requests with this method whose path ends with `suffix`.
    pub fn sent(&self, method: &str, suffix: &str) -> Vec<Req> {
        self.requests()
            .into_iter()
            .filter(|r| r.method == method && r.path.ends_with(suffix))
            .collect()
    }

    pub fn set(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().unwrap());
    }
}

/// A free port for a sign-in's listener, which the binary opens later. It is
/// below the range the system gives out for port 0 (from 32768 on Linux), so
/// no other test's server or connection can take it in between.
fn login_port() -> u16 {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let base = std::process::id() as usize % 10_000;
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        assert!(n < 10_000, "no free port for a sign-in");
        let port = 20_000 + ((base + n) % 10_000) as u16;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn read_req(stream: &mut TcpStream) -> Option<Req> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((n, v)) = h.split_once(':') {
            headers.push((n.trim().to_string(), v.trim().to_string()));
        }
    }
    let len: usize = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; len];
    reader.read_exact(&mut body).ok()?;
    let (path, qs) = target.split_once('?').unwrap_or((&target, ""));
    let query = qs
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(n, v)| (n.to_string(), decode(v)))
        .collect();
    Some(Req {
        method,
        target: target.clone(),
        path: decode(path),
        query,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
        body_len: len,
        bytes: body,
    })
}

fn handle(mut stream: TcpStream, state: &Arc<Mutex<State>>) {
    let Some(req) = read_req(&mut stream) else {
        return;
    };
    if req.path.starts_with("/r2/") || req.path.starts_with("/public/") {
        let raw = {
            let mut st = state.lock().unwrap();
            st.requests.push(req.clone());
            storage(&req, &mut st)
        };
        let mut out = format!("HTTP/1.1 {} X\r\n", raw.status);
        for (n, v) in &raw.headers {
            out.push_str(&format!("{n}: {v}\r\n"));
        }
        let len = raw.content_length.unwrap_or(raw.body.len());
        out.push_str(&format!("Content-Length: {len}\r\nConnection: close\r\n\r\n"));
        let mut bytes = out.into_bytes();
        if req.method != "HEAD" {
            bytes.extend_from_slice(&raw.body);
        }
        let _ = stream.write_all(&bytes);
        return;
    }
    let (status, body) = {
        let mut st = state.lock().unwrap();
        st.requests.push(req.clone());
        route(&req, &mut st)
    };
    let body = body.to_string();
    let out = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(out.as_bytes());
}

fn not_found() -> (u16, Value) {
    (400, fixture("graph/error-not-found.json"))
}

fn route(req: &Req, st: &mut State) -> (u16, Value) {
    let p = req.path.as_str();
    let before = &st.requests[..st.requests.len() - 1];
    let now_blocked = st
        .blocked_after
        .as_ref()
        .is_some_and(|after| before.iter().any(|r| r.path.contains(after)))
        || (st.blocked_after_write && before.iter().any(|r| r.method != "GET"));
    if now_blocked || st.blocked_at.iter().any(|at| p.contains(at)) {
        let api = if p.starts_with("/threads") { "threads" } else { "graph" };
        return (400, fixture(&format!("{api}/error-access-blocked.json")));
    }
    if let Some(rest) = p.strip_prefix("/graph/v27.0") {
        let expired = st.expired && !rest.starts_with("/oauth");
        let expired =
            expired || (st.expired_after_write && req.method == "GET" && before.iter().any(|r| r.method != "GET"));
        if expired || st.expired_at.as_deref().is_some_and(|at| rest.ends_with(at)) {
            return (400, fixture("graph/error-expired-token.json"));
        }
        return graph(req, st, rest);
    }
    if let Some(rest) = p.strip_prefix("/rupload") {
        return rupload(req, st, rest);
    }
    if let Some(rest) = p.strip_prefix("/threads/v1.0") {
        return threads(req, st, rest);
    }
    if let Some(rest) = p.strip_prefix("/threads") {
        return threads_root(req, rest);
    }
    not_found()
}

fn bearer(req: &Req, token: &str) -> bool {
    req.header("Authorization") == Some(&format!("Bearer {token}"))
}

fn graph(req: &Req, st: &mut State, rest: &str) -> (u16, Value) {
    let page = format!("/{PAGE}");
    let ig = format!("/{IG}");
    if rest == "/oauth/access_token" && req.method == "POST" {
        let ok_client = req.form("client_id").as_deref() == Some(APP_ID)
            && req.form("client_secret").as_deref() == Some(APP_SECRET);
        return match req.form("grant_type").as_deref() {
            Some("authorization_code")
                if ok_client
                    && req.form("code").as_deref() == Some("synthetic-code")
                    && req.form("redirect_uri").as_deref() == Some(REDIRECT)
                    && req.form("code_verifier").is_some() =>
            {
                (200, fixture("graph/token-short.json"))
            }
            Some("fb_exchange_token")
                if ok_client && req.form("fb_exchange_token").as_deref() == Some("synthetic-short-token") =>
            {
                (200, fixture("graph/token-long.json"))
            }
            _ => (400, fixture("graph/oauth-code-used.json")),
        };
    }
    if rest.starts_with("/me/") {
        if !bearer(req, "synthetic-long-token") {
            return (400, fixture("graph/error-expired-token.json"));
        }
        return match rest {
            "/me/permissions" => (200, fixture("graph/permissions.json")),
            "/me/accounts" => (200, fixture("graph/accounts.json")),
            _ => not_found(),
        };
    }
    if rest == format!("/{APP_ID}/uploads") || rest.starts_with("/upload:") {
        if !bearer(req, "synthetic-long-token") && req.header("Authorization") != Some("OAuth synthetic-long-token") {
            return (400, fixture("graph/error-expired-token.json"));
        }
        return if rest.starts_with("/upload:") {
            (200, json!({"h": "2:c3ludGhldGljaGFuZGxl"}))
        } else {
            (200, json!({"id": "upload:MTpzeW50aGV0aWM="}))
        };
    }
    if !bearer(req, "synthetic-page-token") {
        return (400, fixture("graph/error-expired-token.json"));
    }
    let fields = req.q("fields").unwrap_or("");
    let id = rest.trim_start_matches('/').to_string();
    if st.deleted.contains(&id) {
        if req.method == "GET" && st.delete_lag > 0 {
            st.delete_lag -= 1;
        } else {
            return not_found();
        }
    } else if req.method == "DELETE" {
        return match st.delete {
            Deletion::SaysNo => (200, json!({"success": false})),
            Deletion::Refused => (
                400,
                json!({"error": {"message": "This video cannot be deleted", "type": "OAuthException", "code": 100}}),
            ),
            Deletion::Unsupported => not_found(),
            Deletion::ServerError => (500, json!({})),
            Deletion::LostAnswer => {
                st.deleted.push(id);
                (502, json!({}))
            }
            Deletion::Works => {
                st.deleted.push(id);
                (200, json!({"success": true}))
            }
        };
    }
    match (req.method.as_str(), rest) {
        ("GET", r) if r == page => (200, fixture("graph/page.json")),
        ("GET", r) if r == format!("{page}/posts") => (200, fixture("graph/fb-posts.json")),
        ("POST", r) if r == format!("{page}/video_reels") => match req.form("upload_phase").as_deref() {
            Some("start") => (200, fixture("graph/fb-reel-start.json")),
            Some("finish") => (200, fixture("graph/fb-reel-finish.json")),
            _ => not_found(),
        },
        ("POST", r) if r == format!("{page}/videos") => (200, json!({"id": "300000000000002"})),
        ("GET", r) if r == ig => (200, fixture("graph/ig-user.json")),
        ("GET", r) if r == format!("{ig}/media") => (200, fixture("graph/ig-media.json")),
        ("POST", r) if r == format!("{ig}/media") => (200, fixture("graph/ig-container-created.json")),
        ("POST", r) if r == format!("{ig}/media_publish") => {
            if req.form("creation_id").as_deref() == Some("17950000000000001") {
                (200, fixture("graph/ig-published.json"))
            } else {
                not_found()
            }
        }
        ("GET", "/17950000000000001") => {
            st.container_polls += 1;
            if st.container_polls < 2 {
                (200, fixture("graph/ig-container-in-progress.json"))
            } else {
                (200, fixture("graph/ig-container-finished.json"))
            }
        }
        ("GET", "/17900000000000001") => (200, fixture("graph/ig-media-one.json")),
        ("GET", "/17900000000000001/insights") => (200, fixture("graph/ig-insights.json")),
        ("GET", "/17900000000000001/comments") => (
            200,
            with_replies(fixture("graph/ig-comments.json"), st, "replies", IG, "example_studio"),
        ),
        ("POST", r) if r.starts_with("/178") && r.ends_with("/replies") => {
            let parent = r.trim_start_matches('/').trim_end_matches("/replies").to_string();
            (
                200,
                json!({"id": reply(st, parent, req.form("message").unwrap_or_default(), "1780000000000")}),
            )
        }
        ("GET", "/300000000000001/video_insights") | ("GET", "/300000000000002/video_insights") => {
            (200, fixture("graph/fb-video-insights.json"))
        }
        ("GET", "/300000000000002") if fields == "status" => {
            st.video_polls += 1;
            if st.video_polls < 2 {
                (200, fixture("graph/fb-video-processing.json"))
            } else {
                (200, fixture("graph/fb-video-ready.json"))
            }
        }
        ("POST", "/300000000000002") => move_post(req, st),
        ("POST", r) if r == format!("{page}_200000000000002") => move_post(req, st),
        ("GET", "/300000000000002") => {
            let at = scheduled_at(st);
            let mut v = match at {
                Some(at) => {
                    let mut v = fixture("graph/fb-video-scheduled.json");
                    let at = at.strftime("%Y-%m-%dT%H:%M:%S+0000").to_string();
                    v["scheduled_publish_time"] = at.clone().into();
                    v["status"]["publishing_phase"]["publish_time"] = at.into();
                    v
                }
                None => fixture("graph/fb-video.json"),
            };
            if let Some(from) = &st.video_from {
                v["from"]["id"] = from.clone().into();
            }
            (200, v)
        }
        ("GET", r) if r == format!("{page}_200000000000001/comments") => (
            200,
            with_replies(
                fixture("graph/fb-comments.json"),
                st,
                "comments",
                PAGE,
                "Example Studio",
            ),
        ),
        ("GET", r) if r.starts_with(&format!("{page}_2")) => {
            let id = r.trim_start_matches('/');
            let posts = fixture("graph/fb-posts.json");
            match posts["data"].as_array().unwrap().iter().find(|p| p["id"] == id) {
                Some(p) => {
                    let mut p = p.clone();
                    if let Some(at) = scheduled_at(st) {
                        p["is_published"] = false.into();
                        p["scheduled_publish_time"] = at.as_second().into();
                    }
                    (200, p)
                }
                None => not_found(),
            }
        }
        ("POST", r) if r.starts_with("/200000000000001_4") && r.ends_with("/comments") => {
            let parent = r.trim_start_matches('/').trim_end_matches("/comments").to_string();
            (
                200,
                json!({"id": reply(st, parent, req.form("message").unwrap_or_default(), "200000000000001_4000000000")}),
            )
        }
        _ => not_found(),
    }
}

/// The scheduled post's time, a move included once it shows.
fn scheduled_at(st: &mut State) -> Option<jiff::Timestamp> {
    let lags = st.moved_to.is_some() && st.move_lag > 0;
    st.move_lag -= usize::from(lags);
    match st.moved_to.filter(|_| !lags) {
        Some(t) => jiff::Timestamp::from_second(t).ok(),
        None => st
            .scheduled_in
            .map(|secs| jiff::Timestamp::now() + jiff::SignedDuration::from_secs(secs)),
    }
}

fn move_post(req: &Req, st: &mut State) -> (u16, Value) {
    let (moves, answer) = match st.moving {
        Moving::Works => (true, (200, json!({"success": true}))),
        Moving::SaysNo => (false, (200, json!({"success": false}))),
        Moving::Unsupported => (false, not_found()),
        Moving::Ignored => (false, (200, json!({"success": true}))),
        Moving::ServerError => (false, (500, json!({}))),
        Moving::LostAnswer => (true, (502, json!({}))),
    };
    if moves {
        st.moved_to = req.form("scheduled_publish_time").and_then(|t| t.parse().ok());
    }
    answer
}

/// A reply posted: remembered, so the next read of the thread shows it.
fn reply(st: &mut State, parent: String, text: String, prefix: &str) -> String {
    st.next_id += 1;
    let width = 17 - prefix.len().min(17);
    let id = format!("{prefix}{:0width$}", 90 + st.next_id, width = width.max(2));
    st.replies.push((parent, id.clone(), text));
    id
}

/// The fixture's threads with the replies posted so far under their top
/// comments.
fn with_replies(mut v: Value, st: &State, edge: &str, our_id: &str, our_name: &str) -> Value {
    for c in v["data"].as_array_mut().unwrap() {
        let id = c["id"].as_str().unwrap().to_string();
        for (parent, rid, text) in &st.replies {
            if *parent != id {
                continue;
            }
            let item = if edge == "replies" {
                json!({"id": rid, "text": text, "timestamp": "2027-01-07T12:00:00+0000", "username": our_name,
                       "like_count": 0, "hidden": false, "from": {"id": our_id, "username": our_name}})
            } else {
                json!({"id": rid, "message": text, "created_time": "2027-01-07T12:00:00+0000",
                       "from": {"id": our_id, "name": our_name}, "like_count": 0, "is_hidden": false})
            };
            if c[edge]["data"].as_array().is_none() {
                c[edge] = json!({"data": []});
            }
            c[edge]["data"].as_array_mut().unwrap().push(item);
        }
    }
    v
}

fn rupload(req: &Req, st: &State, rest: &str) -> (u16, Value) {
    let known = rest == "/ig-api-upload/v27.0/17950000000000001" || rest == "/video-upload/v27.0/300000000000002";
    let authorized = req.header("Authorization") == Some("OAuth synthetic-page-token");
    let bytes_ok = req.header("offset") == Some("0")
        && req.header("file_size").and_then(|s| s.parse::<usize>().ok()) == Some(req.body_len)
        && req.body_len > 0;
    let hosted = req.header("file_url").is_some_and(|u| u.starts_with("https://")) && req.body_len == 0;
    if req.method != "POST" || !known || !authorized || st.upload_fails || !(bytes_ok || hosted) {
        return (400, fixture("graph/rupload-failed.json"));
    }
    (200, fixture("graph/rupload-ok.json"))
}

fn threads_root(req: &Req, rest: &str) -> (u16, Value) {
    match (req.method.as_str(), rest) {
        ("POST", "/oauth/access_token") => {
            let ok = req.form("grant_type").as_deref() == Some("authorization_code")
                && req.form("client_id").as_deref() == Some(THREADS_APP_ID)
                && req.form("client_secret").as_deref() == Some(THREADS_APP_SECRET)
                && req.form("code").as_deref() == Some("synthetic-code")
                && req.form("redirect_uri").as_deref() == Some(REDIRECT);
            if ok {
                (200, fixture("threads/token-short.json"))
            } else {
                (400, fixture("threads/oauth-code-used.json"))
            }
        }
        ("GET", "/access_token") => {
            let ok = req.q("grant_type") == Some("th_exchange_token")
                && req.q("client_secret") == Some(THREADS_APP_SECRET)
                && req.q("access_token") == Some("synthetic-threads-short");
            if ok {
                (200, fixture("threads/token-long.json"))
            } else {
                (400, fixture("threads/oauth-code-used.json"))
            }
        }
        ("GET", "/refresh_access_token") => (200, fixture("threads/token-long.json")),
        _ => not_found(),
    }
}

fn threads(req: &Req, st: &mut State, rest: &str) -> (u16, Value) {
    if !bearer(req, "synthetic-threads-long") {
        return (400, fixture("graph/error-expired-token.json"));
    }
    let user = format!("/{THREADS_USER}");
    match (req.method.as_str(), rest) {
        ("GET", "/me") => (200, fixture("threads/me.json")),
        ("GET", "/me/threads") => (200, fixture("threads/posts.json")),
        ("GET", "/me/threads_insights") => (200, fixture("threads/profile-insights.json")),
        ("GET", "/18000000000000001") => (200, fixture("threads/post.json")),
        ("GET", "/18000000000000001/insights") => (200, fixture("threads/insights.json")),
        ("GET", "/18000000000000001/conversation") => {
            let mut v = fixture("threads/conversation.json");
            for (parent, id, text) in &st.replies {
                v["data"].as_array_mut().unwrap().push(json!({
                    "id": id, "text": text, "username": "example_studio",
                    "permalink": format!("https://www.threads.com/@example_studio/post/ExAmPlE{}", &id[id.len() - 4..]),
                    "timestamp": "2027-01-07T12:00:00+0000", "is_reply": true, "replied_to": {"id": parent},
                    "root_post": {"id": "18000000000000001"}, "hide_status": "NOT_HUSHED", "is_reply_owned_by_me": true,
                }));
            }
            (200, v)
        }
        ("POST", r) if r == format!("{user}/threads") => match req.form("media_type").as_deref() {
            Some("VIDEO") if req.form("video_url").is_some() => {
                st.threads_video = req.form("video_url");
                if st.threads_container_fails {
                    let message = quoted(st, "The media could not be fetched from this URI");
                    return (
                        400,
                        json!({"error": {"message": message, "type": "OAuthException", "code": 9004}}),
                    );
                }
                (200, fixture("threads/container-created.json"))
            }
            Some("TEXT") => {
                st.threads_pending = Some((
                    req.form("reply_to_id").unwrap_or_default(),
                    req.form("text").unwrap_or_default(),
                ));
                (200, json!({"id": "18500000000000002"}))
            }
            _ => not_found(),
        },
        ("GET", "/18500000000000001") => {
            if st.threads_fetch_fails {
                let mut v = fixture("threads/container-error.json");
                v["error_message"] = quoted(st, v["error_message"].as_str().unwrap()).into();
                (200, v)
            } else {
                (200, fixture("threads/container-finished.json"))
            }
        }
        ("POST", r) if r == format!("{user}/threads_publish") => match req.form("creation_id").as_deref() {
            Some("18500000000000001") => (200, fixture("threads/published.json")),
            Some("18500000000000002") => {
                let (parent, text) = st.threads_pending.take().unwrap_or_default();
                (200, json!({"id": reply(st, parent, text, "1810000000000")}))
            }
            _ => not_found(),
        },
        _ => not_found(),
    }
}

/// Threads' error text, with what a test has it quote.
fn quoted(st: &State, text: &str) -> String {
    let url = st.threads_video.clone().unwrap_or_default();
    match &st.threads_quotes {
        Some(q) => format!("{text}: {}", q.replace("{url}", &url)),
        None => text.to_string(),
    }
}

/// An answer of R2's: XML or bytes, with headers, and for a HEAD the length
/// it reports with no body.
struct Raw {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    content_length: Option<usize>,
}

impl Raw {
    fn new(status: u16) -> Raw {
        Raw {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            content_length: None,
        }
    }

    fn xml(status: u16, fixture: &str) -> Raw {
        let mut r = Raw::new(status);
        r.headers.push(("Content-Type".into(), "application/xml".into()));
        r.body = fixture_text(fixture).into_bytes();
        r
    }

    /// An object's headers; its bytes too unless `head`.
    fn object(o: &Object, status: u16) -> Raw {
        let mut r = Raw::new(status);
        r.headers = vec![
            ("Content-Type".into(), o.content_type.clone()),
            ("Last-Modified".into(), o.modified.clone()),
        ];
        let etag = o.etag_as.clone().unwrap_or_else(|| o.etag());
        if !etag.is_empty() {
            r.headers.push(("ETag".into(), format!("\"{etag}\"")));
        }
        r.content_length = Some(o.bytes.len());
        r
    }

    /// An object as a GET answers it: whole, or its first byte when asked
    /// for that range. `length` is the length it reports instead of its own.
    fn read(o: &Object, range: Option<&str>, length: Option<usize>) -> Raw {
        let total = length.unwrap_or(o.bytes.len());
        if range != Some("bytes=0-0") {
            let mut r = Raw::object(o, 200);
            r.body = o.bytes.clone();
            r.content_length = Some(total);
            return r;
        }
        let mut r = Raw::object(o, 206);
        r.headers.push(("Content-Range".into(), format!("bytes 0-0/{total}")));
        r.content_length = None;
        r.body = o.bytes[..1].to_vec();
        r
    }
}

/// R2's S3 endpoint (`/r2/<account>/<bucket>[/<key>]`), which checks each
/// request's SigV4 signature against the test token, in its headers or in a
/// signed link's query, and the bucket's public address (`/public/<host>/<key>`), which takes no credential.
fn storage(req: &Req, st: &mut State) -> Raw {
    if let Some(rest) = req.path.strip_prefix("/public/") {
        let (host, key) = rest.split_once('/').unwrap_or((rest, ""));
        if let Some(code) = st.public_status {
            return Raw::new(code);
        }
        if let (Some(code), "HEAD") = (st.public_head_status, req.method.as_str()) {
            return Raw::new(code);
        }
        let ours = Some(host) == R2_PUBLIC.strip_prefix("https://");
        let length = st.public_length;
        let sized = |mut r: Raw| {
            if let (Some(n), Some(_)) = (length, r.content_length) {
                r.content_length = Some(n);
            }
            r
        };
        return match (ours, st.objects.get(key), req.method.as_str()) {
            (true, Some(o), "HEAD") => sized(Raw::object(o, 200)),
            (true, Some(o), "GET") if req.header("Range").is_some() => Raw::read(o, req.header("Range"), None),
            _ => Raw::new(404),
        };
    }
    let by_link = req.q("X-Amz-Signature").is_some();
    if let (true, Some(code)) = (by_link, st.link_status) {
        return Raw::xml(code, "r2/error-access-denied.xml");
    }
    let checked = if by_link { check_link(req) } else { check_signature(req) };
    if let Err(why) = checked {
        let mut r = Raw::xml(403, "r2/error-signature.xml");
        r.headers.push(("X-Test-Why".into(), why));
        return r;
    }
    let rest = req.path.strip_prefix("/r2/").unwrap_or("");
    let mut parts = rest.splitn(3, '/');
    let (account, bucket, key) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
    );
    if account != R2_ACCOUNT || bucket != R2_BUCKET {
        return Raw::xml(404, "r2/error-no-such-bucket.xml");
    }
    match (req.method.as_str(), key) {
        ("GET", "") if req.q("lifecycle").is_some() => match st.lifecycle_status {
            Some(404) => Raw::xml(404, "r2/error-no-lifecycle.xml"),
            Some(code) => Raw::xml(code, "r2/error-access-denied.xml"),
            None => Raw::xml(200, "r2/lifecycle.xml"),
        },
        ("GET", "") if req.q("list-type") == Some("2") => {
            let prefix = req.q("prefix").unwrap_or("");
            match st.objects.iter().find(|(k, _)| k.starts_with(prefix)) {
                Some((k, o)) => {
                    let mut r = Raw::xml(200, "r2/list-objects.xml");
                    let xml = String::from_utf8(r.body)
                        .unwrap()
                        .replace("threads/0000000000000001.mp4", k)
                        .replace("<Size>1</Size>", &format!("<Size>{}</Size>", o.bytes.len()));
                    r.body = xml.into_bytes();
                    r
                }
                None => Raw::xml(200, "r2/list-objects-empty.xml"),
            }
        }
        ("GET", k) if !k.is_empty() => match st.objects.get(k) {
            Some(o) => Raw::read(o, req.header("Range"), st.link_length),
            None => Raw::xml(404, "r2/error-no-such-key.xml"),
        },
        ("HEAD", k) if !k.is_empty() => match st.objects.get(k) {
            Some(o) => Raw::object(o, 200),
            None => Raw::new(404),
        },
        ("PUT", k) if !k.is_empty() => {
            let hash = meta::sigv4::sha256_hex(&req.bytes);
            if req.header("x-amz-content-sha256") != Some(hash.as_str()) {
                return Raw::xml(400, "r2/error-content-sha256.xml");
            }
            let o = Object {
                bytes: req.bytes.clone(),
                content_type: req.header("Content-Type").unwrap_or("").to_string(),
                modified: http_date(jiff::Timestamp::now()),
                etag_as: None,
            };
            let etag = st.put_etag.clone().unwrap_or_else(|| o.etag());
            let mut r = Raw::new(200);
            r.headers.push(("ETag".into(), format!("\"{etag}\"")));
            st.objects.insert(k.to_string(), o);
            r
        }
        _ => Raw::xml(400, "r2/error-no-such-bucket.xml"),
    }
}

/// A time as an HTTP date (`Last-Modified`).
fn http_date(t: jiff::Timestamp) -> String {
    jiff::fmt::rfc2822::DateTimePrinter::new()
        .timestamp_to_rfc9110_string(&t)
        .unwrap()
}

/// The request's `Authorization` has SigV4's shape for the test token and
/// R2's scope, and its signature is the one the test secret gives over the
/// request as it arrived: its method, path, query and signed headers.
fn check_signature(req: &Req) -> Result<(), String> {
    use meta::sigv4;
    let auth = req.header("Authorization").ok_or("no Authorization")?;
    let rest = auth
        .strip_prefix("AWS4-HMAC-SHA256 Credential=")
        .ok_or("not AWS4-HMAC-SHA256")?;
    let (credential, rest) = rest.split_once(",SignedHeaders=").ok_or("no SignedHeaders")?;
    let (signed, signature) = rest.split_once(",Signature=").ok_or("no Signature")?;
    let amz_date = req.header("x-amz-date").ok_or("no x-amz-date")?;
    let day = amz_date.get(..8).ok_or("a short x-amz-date")?;
    if credential != format!("{R2_KEY_ID}/{day}/auto/s3/aws4_request") {
        return Err(format!("credential {credential}"));
    }
    let names: Vec<&str> = signed.split(';').collect();
    for needed in ["host", "x-amz-content-sha256", "x-amz-date"] {
        if !names.contains(&needed) {
            return Err(format!("{needed} is not signed"));
        }
    }
    if signature.len() != 64
        || !signature
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("the signature is not 64 hex digits".into());
    }
    let headers: Vec<(String, String)> = names
        .iter()
        .map(|n| (n.to_string(), req.header(n).unwrap_or("").to_string()))
        .collect();
    let (path, query) = req.target.split_once('?').unwrap_or((&req.target, ""));
    let payload = req.header("x-amz-content-sha256").unwrap_or("");
    let (canonical, _) = sigv4::canonical_request(&req.method, path, query, &headers, payload);
    let scope = sigv4::Scope {
        region: "auto",
        service: "s3",
    };
    let sts = sigv4::string_to_sign(amz_date, &sigv4::credential_scope(day, scope), &canonical);
    if sigv4::signature(R2_SECRET, day, scope, &sts) != signature {
        return Err("SignatureDoesNotMatch".into());
    }
    Ok(())
}

/// The request's query is a signed link's for the test token and R2's scope,
/// its signature is the test secret's over this very request, and it has not
/// expired. A link carries no credential but itself.
fn check_link(req: &Req) -> Result<(), String> {
    use meta::sigv4;
    if req.header("Authorization").is_some() {
        return Err("a signed link and an Authorization".into());
    }
    let (path, query) = req.target.split_once('?').unwrap_or((&req.target, ""));
    let (signed, signature) = query.split_once("&X-Amz-Signature=").ok_or("no X-Amz-Signature last")?;
    let get = |n: &str| req.q(n).ok_or(format!("no {n}"));
    let when = get("X-Amz-Date")?;
    let day = when.get(..8).ok_or("a short X-Amz-Date")?;
    if get("X-Amz-Algorithm")? != "AWS4-HMAC-SHA256" || get("X-Amz-SignedHeaders")? != "host" {
        return Err("another algorithm or other headers".into());
    }
    if get("X-Amz-Credential")? != format!("{R2_KEY_ID}/{day}/auto/s3/aws4_request") {
        return Err("another credential".into());
    }
    let lasts: i64 = get("X-Amz-Expires")?
        .parse()
        .map_err(|_| "X-Amz-Expires is no number")?;
    if !(1..=604_800).contains(&lasts) {
        return Err(format!("X-Amz-Expires {lasts}"));
    }
    let at = jiff::civil::DateTime::strptime("%Y%m%dT%H%M%SZ", when)
        .and_then(|t| t.to_zoned(jiff::tz::TimeZone::UTC))
        .map_err(|e| e.to_string())?
        .timestamp();
    let age = jiff::Timestamp::now().as_second() - at.as_second();
    if !(-900..lasts).contains(&age) {
        return Err(format!("expired: {age} s old"));
    }
    let host = [("host".to_string(), req.header("Host").unwrap_or("").to_string())];
    let (canonical, _) = sigv4::canonical_request(&req.method, path, signed, &host, "UNSIGNED-PAYLOAD");
    let scope = sigv4::Scope {
        region: "auto",
        service: "s3",
    };
    let sts = sigv4::string_to_sign(when, &sigv4::credential_scope(day, scope), &canonical);
    if sigv4::signature(R2_SECRET, day, scope, &sts) != signature {
        return Err("SignatureDoesNotMatch".into());
    }
    Ok(())
}

/// `method` on an address at the stand-in, with nothing added, as someone
/// given only the address would: the status and the body's length.
pub fn fetch(method: &str, url: &str) -> (u16, usize) {
    let rest = url.strip_prefix("http://").expect("an address at the stand-in");
    let (host, target) = rest.split_once('/').unwrap();
    let mut s = TcpStream::connect(host).unwrap();
    write!(
        s,
        "{method} /{target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut answer = Vec::new();
    s.read_to_end(&mut answer).unwrap();
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&answer[..end]).into_owned();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, answer.len() - end - 4)
}

/// The profile every test's `meta` acts on ([`Env::cmd`]).
pub const PROFILE: &str = "work";

static N: AtomicUsize = AtomicUsize::new(0);

/// One test's world: its own config directory and vault, and its own
/// stand-in for Meta.
pub struct Env {
    pub dir: PathBuf,
    pub server: Server,
    pub port: u16,
}

impl Env {
    pub fn new() -> Env {
        let n = N.fetch_add(1, Ordering::SeqCst);
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("e2e-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let port = login_port();
        let env = Env {
            dir,
            server: Server::start(),
            port,
        };
        env.bare_cmd().args(["profiles", "add", PROFILE]).assert().success();
        env
    }

    fn envs(&self) -> Vec<(&'static str, String)> {
        vec![
            // The config's lock is under the home directory.
            ("HOME", self.dir.join("home").display().to_string()),
            ("XDG_CONFIG_HOME", self.dir.join("config").display().to_string()),
            ("META_KEYCHAIN_SERVICE", "piekstra.meta.hermetic-tests".into()),
            ("META_TEST_ROOT", self.server.root.clone()),
            ("META_TEST_POLL_MS", "1".into()),
        ]
    }

    /// `meta --profile work` in this test's world.
    pub fn cmd(&self) -> Command {
        let mut c = self.bare_cmd();
        c.args(["--profile", PROFILE]);
        c
    }

    /// `meta` in this test's world, with no `--profile`.
    pub fn bare_cmd(&self) -> Command {
        let mut c = command();
        for (k, v) in self.envs() {
            c.env(k, v);
        }
        c
    }

    /// The apps set up as the owner would: ids, secrets on standard input,
    /// and the listener's port.
    pub fn with_apps(self) -> Env {
        self.cmd()
            .args(["config", "set", "port", &self.port.to_string()])
            .assert()
            .success();
        self.cmd()
            .args(["auth", "set-app", "--app-id", APP_ID, "--stdin"])
            .write_stdin(format!("{APP_SECRET}\n"))
            .assert()
            .success();
        self.cmd()
            .args(["auth", "set-app", "--threads", "--app-id", THREADS_APP_ID, "--stdin"])
            .write_stdin(format!("{THREADS_APP_SECRET}\n"))
            .assert()
            .success();
        self
    }

    /// R2 hosting set as the owner would: a private bucket, and the token's
    /// secret on standard input.
    pub fn with_hosting(self) -> Env {
        self.set_r2(&[])
    }

    /// The same, for a bucket with a public address.
    pub fn with_public_hosting(self) -> Env {
        self.set_r2(&["--public-url", R2_PUBLIC])
    }

    fn set_r2(self, extra: &[&str]) -> Env {
        self.cmd()
            .args([
                "hosting",
                "set-r2",
                "--account-id",
                R2_ACCOUNT,
                "--bucket",
                R2_BUCKET,
                "--access-key-id",
                R2_KEY_ID,
                "--stdin",
            ])
            .args(extra)
            .write_stdin(format!("{R2_SECRET}\n"))
            .assert()
            .success();
        self
    }

    /// The config file's path.
    pub fn config_path(&self) -> PathBuf {
        self.dir.join("config/meta/config.json")
    }

    /// The vault key's file: removing it makes any read of the vault fail,
    /// as a Keychain read would without its item.
    pub fn vault_key_dir(&self) -> PathBuf {
        self.dir.join("config").join("meta").join("test-keys")
    }

    /// Run `auth login --no-browser` and play the browser: each sign-in
    /// address it prints gets the code back on the listener, with its state.
    pub fn login(&self, extra: &[&str]) -> (i32, String, String) {
        let mut c = StdCommand::new(bin());
        for var in ["META_PLATFORM", "META_CONFIG"] {
            c.env_remove(var);
        }
        for (k, v) in self.envs() {
            c.env(k, v);
        }
        let mut child = c
            .args([
                "--profile",
                PROFILE,
                "auth",
                "login",
                "--no-browser",
                "--json",
                "--timeout",
                "1",
            ])
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let mut seen = String::new();
        for line in BufReader::new(stderr).lines() {
            let line = line.unwrap();
            seen.push_str(&line);
            seen.push('\n');
            let is_signin = line.contains("/dialog/oauth?") || line.contains("/oauth/authorize?");
            if let (true, Some(at)) = (is_signin, line.find("state=")) {
                let state: String = line[at + 6..].chars().take_while(|c| *c != '&').collect();
                self.callback(&format!("code=synthetic-code&state={state}"));
            }
        }
        let out = child.wait_with_output().unwrap();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            seen,
        )
    }

    /// The browser arriving at the listener.
    pub fn callback(&self, query: &str) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        // The listener answers only a Host naming it, port included.
        let port = self.port;
        write!(
            s,
            "GET /callback?{query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut answer = String::new();
        let _ = s.read_to_string(&mut answer);
    }

    /// Apps set and both sign-ins made.
    pub fn signed_in() -> Env {
        let env = Env::new().with_apps();
        let (code, out, err) = env.login(&[]);
        assert_eq!(code, 0, "login failed:\n{out}\n{err}");
        env
    }

    /// A video file in the test's directory.
    pub fn video(&self, name: &str, width: u32, height: u32, seconds: u32, moov_first: bool) -> PathBuf {
        let p = self.dir.join(name);
        std::fs::write(&p, meta::mp4::synthetic(width, height, seconds, moov_first)).unwrap();
        p
    }

    pub fn json(&self, args: &[&str]) -> (i32, Value) {
        let out = self.cmd().args(args).arg("--json").output().unwrap();
        let v = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| {
            panic!(
                "not JSON from {args:?}:\n{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out.status.code().unwrap_or(-1), v)
    }
}

/// A document read the way a social/v1 consumer reads it
/// (`pk_cli_social::read`: the tag checked, the shape typed), and written
/// back unchanged, so no field meta emits is lost or reshaped.
pub fn social<T: serde::de::DeserializeOwned + serde::Serialize>(v: &Value, schema: &str) -> T {
    let typed: T = pk_cli_social::read(v, schema).unwrap_or_else(|e| panic!("{schema}: {e}\n{v}"));
    assert_eq!(
        &serde_json::to_value(&typed).unwrap(),
        v,
        "{schema} must write back unchanged"
    );
    typed
}
