//! Cloudflare R2 as where Threads fetches a video from.
//!
//! Threads takes a video only as an https address, which it fetches while
//! the post is being published. meta puts the file in the owner's R2 bucket
//! through R2's S3 API (`PutObject`, signed with SigV4, region `auto`),
//! checks that the address it will hand Threads serves it, and hands it
//! over. For a private bucket, the default, that address is a signed link
//! to the one object, good for [`LINK_SECONDS`]; R2 charges nothing for a
//! request it refuses, so a private bucket cannot run up a bill from
//! strangers. A bucket with a public address (`hosting set-r2
//! --public-url`) uses that. The bucket's lifecycle rule deletes the object
//! about a day later; meta never deletes it.
//!
//! A signed link is a credential until it expires: it is a [`Secret`], and
//! no message, note or document carries it.
//!
//! The key is the file's content (`threads/<16 hex of its SHA-256>.mp4`), so
//! a retry of the same file finds the object already there and sends nothing,
//! and a retry after the lifecycle rule removed it sends it again.

use std::io::Read;
use std::path::Path;
use std::time::Duration;

use md5::Md5;
use pk_cli_core::transport::{require_secure_url, HttpRequest, HttpResponse, Transport};
use pk_cli_core::{block_on, CliError, Reason};
use pk_cli_secrets::Secret;
use sha2::{Digest, Sha256};

use crate::config::R2Settings;
use crate::sigv4::{self, Credentials, Scope};
use crate::store::R2Credentials;
use crate::{now, BIN, CMD};

/// Where meta's objects go in the bucket.
pub const KEY_PREFIX: &str = "threads/";

/// R2's signing scope: its one region, `auto`, and S3.
pub const SCOPE: Scope<'static> = Scope {
    region: "auto",
    service: "s3",
};

/// An object already in the bucket is used again only while it is younger
/// than this. The lifecycle rule deletes objects about a day after their
/// upload, so an older one could vanish while Threads fetches it; sending it
/// again starts its day over.
pub const REUSE_WITHIN: u64 = 12 * 3600;

/// How long a signed link works, in seconds: Threads fetches the video in
/// the minutes after it is given one. R2 takes 1 second to 7 days.
pub const LINK_SECONDS: u32 = 3600;

/// The largest video meta puts in the bucket. R2 bills what is stored past
/// 10 GB, and the videos are a few MB each.
pub const MAX_HOSTED_BYTES: u64 = 100 * 1024 * 1024;

/// The bucket's public address does not serve the object.
pub const NOT_PUBLIC: Reason = Reason::Provider("not_public");

/// A signed link does not serve the object.
pub const NOT_SERVED: Reason = Reason::Provider("not_served");

/// How many times one request to R2 is tried on a transient answer.
const ATTEMPTS: u32 = 3;

/// A file's checksums, read once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    pub sha256: String,
    pub md5: String,
    pub len: u64,
}

impl Fingerprint {
    pub fn of_bytes(bytes: &[u8]) -> Fingerprint {
        Fingerprint {
            sha256: sigv4::hex(&Sha256::digest(bytes)),
            md5: sigv4::hex(&Md5::digest(bytes)),
            len: bytes.len() as u64,
        }
    }

    /// The file's checksums, read in pieces: a dry run's, which keeps no copy.
    pub fn of_file(path: &Path) -> Result<Fingerprint, CliError> {
        let shown = path.display();
        let mut f = std::fs::File::open(path).map_err(|e| CliError::Usage(format!("{shown}: {e}")))?;
        let (mut sha, mut md5, mut len) = (Sha256::new(), Md5::new(), 0u64);
        let mut buf = vec![0; 1 << 20];
        loop {
            let n = f.read(&mut buf).map_err(|e| CliError::Usage(format!("{shown}: {e}")))?;
            if n == 0 {
                break;
            }
            sha.update(&buf[..n]);
            md5.update(&buf[..n]);
            len += n as u64;
        }
        Ok(Fingerprint {
            sha256: sigv4::hex(&sha.finalize()),
            md5: sigv4::hex(&md5.finalize()),
            len,
        })
    }

    /// The object's key: the same file always has the same one.
    pub fn key(&self, ext: &str) -> String {
        format!("{KEY_PREFIX}{}.{ext}", &self.sha256[..16])
    }
}

/// The key's extension and the object's `Content-Type`, from the file's
/// name: a QuickTime file stays one.
pub fn file_type(path: &Path) -> (&'static str, &'static str) {
    let mov = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mov"));
    if mov {
        ("mov", "video/quicktime")
    } else {
        ("mp4", "video/mp4")
    }
}

/// Why a file of `len` bytes is too large for the bucket, or `None`.
pub fn too_large(len: u64) -> Option<String> {
    let mb = |n: u64| n.div_ceil(1024 * 1024);
    (len > MAX_HOSTED_BYTES).then(|| {
        format!(
            "{} MB; meta puts at most {} MB in the R2 bucket, which is free up to 10 GB",
            mb(len),
            mb(MAX_HOSTED_BYTES)
        )
    })
}

/// An object's public address; `None` in a private bucket.
pub fn public_url(settings: &R2Settings, key: &str) -> Option<String> {
    settings.public_address().map(|a| format!("{a}/{key}"))
}

/// The address Threads fetches an object from.
#[derive(Debug)]
pub enum Address {
    Public(String),
    /// A signed link, which reads the object for whoever holds it.
    Signed(Secret),
}

impl Address {
    /// The address itself, for the request to Threads only.
    pub fn expose(&self) -> &str {
        match self {
            Address::Public(u) => u,
            Address::Signed(l) => l.expose(),
        }
    }
}

/// What a HEAD of an object answered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Head {
    pub len: Option<u64>,
    /// The ETag without its quotes: the MD5 of a single-part upload.
    pub etag: Option<String>,
    /// `Last-Modified`, Unix seconds.
    pub modified: Option<u64>,
}

impl Head {
    fn of(resp: &HttpResponse) -> Head {
        Head {
            len: resp.header_value("content-length").and_then(|v| v.trim().parse().ok()),
            etag: resp
                .header_value("etag")
                .map(|e| e.trim().trim_start_matches("W/").trim_matches('"').to_ascii_lowercase()),
            modified: resp.header_value("last-modified").and_then(http_date),
        }
    }

    /// Whether this object is the file and young enough to use again: the
    /// same size, an ETag that is the file's MD5 (meta's single-part PUT
    /// gives one), and uploaded less than [`REUSE_WITHIN`] ago. Any other
    /// ETag, a multipart one included, proves nothing about the content, so
    /// the file is sent again.
    pub fn reusable(&self, fp: &Fingerprint, now: u64) -> bool {
        self.len == Some(fp.len)
            && self.etag.as_deref() == Some(fp.md5.as_str())
            && self.modified.is_some_and(|t| now.saturating_sub(t) < REUSE_WITHIN)
    }
}

/// An HTTP date (`Wed, 06 Jan 2027 18:00:00 GMT`) as Unix seconds.
pub fn http_date(v: &str) -> Option<u64> {
    jiff::fmt::rfc2822::DateTimeParser::new()
        .parse_timestamp(v.trim())
        .ok()
        .and_then(|t| u64::try_from(t.as_second()).ok())
}

/// One bucket through R2's S3 API, with its token.
pub struct Bucket<'a, T: Transport> {
    transport: &'a T,
    /// `https://<account>.r2.cloudflarestorage.com`, or the test root's.
    endpoint: String,
    settings: &'a R2Settings,
    creds: &'a R2Credentials,
}

impl<'a, T: Transport> Bucket<'a, T> {
    pub fn new(transport: &'a T, endpoint: String, settings: &'a R2Settings, creds: &'a R2Credentials) -> Self {
        Bucket {
            transport,
            endpoint: endpoint.trim_end_matches('/').to_string(),
            settings,
            creds,
        }
    }

    /// Path-style: `<endpoint>/<bucket>/<key>`.
    fn url(&self, key: &str) -> String {
        format!(
            "{}/{}/{}",
            self.endpoint,
            sigv4::uri_encode(&self.settings.bucket, false),
            sigv4::uri_encode(key, true)
        )
    }

    /// One signed request, built and signed again for each try, and retried
    /// on a transient answer.
    fn send(
        &self,
        build: impl Fn() -> Result<HttpRequest, CliError>,
        payload_hash: &str,
    ) -> Result<HttpResponse, CliError> {
        let creds = Credentials {
            access_key_id: &self.creds.access_key_id,
            secret_access_key: &self.creds.secret_access_key,
        };
        let mut attempt = 0;
        loop {
            attempt += 1;
            let req = build()?;
            require_secure_url(&req.url)?;
            let signed = sigv4::sign(
                req,
                &creds,
                SCOPE,
                &sigv4::amz_date(jiff::Timestamp::now()),
                payload_hash,
            )
            .user_agent(BIN, env!("CARGO_PKG_VERSION"));
            let resp = block_on(self.transport.send(signed))?;
            if transient(&resp) && attempt < ATTEMPTS {
                std::thread::sleep(pause(attempt));
                continue;
            }
            return Ok(resp);
        }
    }

    /// A link that reads the object at `key` for [`LINK_SECONDS`] from now.
    /// It is signed for GET: R2 refuses any other method on it.
    pub fn link(&self, key: &str) -> Secret {
        let creds = Credentials {
            access_key_id: &self.creds.access_key_id,
            secret_access_key: &self.creds.secret_access_key,
        };
        sigv4::presign(
            "GET",
            &self.url(key),
            &creds,
            SCOPE,
            &sigv4::amz_date(jiff::Timestamp::now()),
            LINK_SECONDS,
        )
    }

    /// Read the first byte of `key` by its signed link, as Threads will read
    /// the video: the object is `len` bytes, or with `None` there is no such
    /// object, which R2 says only of a link it takes.
    pub fn check_link(&self, link: &Secret, key: &str, len: Option<u64>) -> Result<(), CliError> {
        require_secure_url(&self.endpoint)?;
        let mut attempt = 0;
        let resp = loop {
            attempt += 1;
            let req = HttpRequest::get(link.expose())
                .header("Range", "bytes=0-0")
                .user_agent(BIN, env!("CARGO_PKG_VERSION"))
                .timeout(Duration::from_secs(30));
            let resp = block_on(self.transport.send(req))?;
            if !transient(&resp) || attempt == ATTEMPTS {
                break resp;
            }
            std::thread::sleep(pause(attempt));
        };
        match (resp.status, len) {
            (404, None) => Ok(()),
            (200 | 206, Some(len)) if served(&resp) == Some(len) => Ok(()),
            (200 | 206, Some(len)) => Err(CliError::Upstream(format!(
                "R2 serves {} for {key} where the file has {len}; Threads could not fetch the video",
                size(served(&resp))
            ))
            .because(NOT_SERVED)
            .with_remedy(format!("run `{CMD} posts create` again"))),
            _ => Err(self.refused(&resp, &format!("a signed link to {key}"))),
        }
    }

    /// The object at `key`, or `None` when there is none.
    pub fn head(&self, key: &str) -> Result<Option<Head>, CliError> {
        let url = self.url(key);
        let resp = self.send(|| Ok(HttpRequest::new("HEAD", url.clone())), sigv4::EMPTY_SHA256)?;
        match resp.status {
            200 => Ok(Some(Head::of(&resp))),
            404 => Ok(None),
            _ => Err(self.refused(&resp, "the check for the object")),
        }
    }

    /// Put the file at `path`, whose checksums are `fp`, at `key`, and check
    /// that R2 kept what was sent: a single-part upload's ETag is its MD5.
    /// Each try reads the file again, so one copy is held at a time, and
    /// sends it only when it is still the file `fp` was taken of: the one
    /// the post was checked with.
    pub fn put(&self, key: &str, path: &Path, content_type: &str, fp: &Fingerprint) -> Result<(), CliError> {
        if let Some(why) = too_large(fp.len) {
            return Err(CliError::Usage(format!("{}: {why}", path.display())));
        }
        let url = self.url(key);
        let timeout = crate::upload::timeout_for(fp.len);
        let resp = self.send(
            || {
                let bytes = std::fs::read(path).map_err(|e| CliError::Usage(format!("{}: {e}", path.display())))?;
                if bytes.len() as u64 != fp.len || sigv4::sha256_hex(&bytes) != fp.sha256 {
                    return Err(CliError::Usage(format!(
                        "{} changed after meta checked it; run `{CMD} posts create` again",
                        path.display()
                    )));
                }
                Ok(HttpRequest::new("PUT", url.clone())
                    .header("Content-Type", content_type)
                    .bytes(bytes)
                    .timeout(timeout))
            },
            &fp.sha256,
        )?;
        if resp.status != 200 {
            return Err(self.refused(&resp, "the upload"));
        }
        let etag = Head::of(&resp).etag;
        if let Some(e) = etag.filter(|e| e.len() == 32 && e.bytes().all(|b| b.is_ascii_hexdigit())) {
            if e != fp.md5 {
                return Err(CliError::Upstream(format!(
                    "R2 stored {key} with the MD5 {e}, and the file's is {}",
                    fp.md5
                ))
                .with_remedy(format!("run `{CMD} posts create` again: the upload is sent anew")));
            }
        }
        Ok(())
    }

    /// The first object under [`KEY_PREFIX`] and its size, by a one-key
    /// `ListObjectsV2`: proof the token reads the bucket.
    pub fn first(&self) -> Result<Option<(String, u64)>, CliError> {
        let query = format!("list-type=2&max-keys=1&prefix={}", sigv4::uri_encode(KEY_PREFIX, false));
        let url = format!(
            "{}/{}?{query}",
            self.endpoint,
            sigv4::uri_encode(&self.settings.bucket, false)
        );
        let resp = self.send(|| Ok(HttpRequest::get(url.clone())), sigv4::EMPTY_SHA256)?;
        if resp.status != 200 {
            return Err(self.refused(&resp, "the listing"));
        }
        let Some(key) = xml_text(&resp.body, "Key") else {
            return Ok(None);
        };
        let size = xml_text(&resp.body, "Size")
            .and_then(|s| s.trim().parse().ok())
            .ok_or_else(|| CliError::Upstream(format!("R2 listed {key} without a size")))?;
        Ok(Some((key, size)))
    }

    /// The bucket's lifecycle rules as they bear on [`KEY_PREFIX`]: the
    /// fewest days after which an enabled rule deletes objects there.
    pub fn lifecycle(&self) -> Lifecycle {
        let url = format!(
            "{}/{}?lifecycle=",
            self.endpoint,
            sigv4::uri_encode(&self.settings.bucket, false)
        );
        match self.send(|| Ok(HttpRequest::get(url.clone())), sigv4::EMPTY_SHA256) {
            Ok(r) if r.status == 200 => match expiry_days(&r.body, KEY_PREFIX) {
                Some(days) => Lifecycle::Expires(days),
                None => Lifecycle::None,
            },
            Ok(r) if r.status == 404 => Lifecycle::None,
            Ok(r) => Lifecycle::Unreadable(format!("R2 answered {}", r.status)),
            Err(e) => Lifecycle::Unreadable(e.message().to_string()),
        }
    }

    /// An R2 refusal as the error a person can act on.
    fn refused(&self, resp: &HttpResponse, what: &str) -> CliError {
        let code = xml_text(&resp.body, "Code").unwrap_or_default();
        let message = xml_text(&resp.body, "Message").unwrap_or_default();
        let said = match (code.is_empty(), message.is_empty()) {
            (true, _) => String::new(),
            (false, true) => format!(": {code}"),
            (false, false) => format!(": {code}: {}", sigv4::redact(&message)),
        };
        let bucket = &self.settings.bucket;
        let said = format!("R2 answered {} to {what}{said}", resp.status);
        match (resp.status, code.as_str()) {
            (403, "RequestTimeTooSkewed") => CliError::Upstream(said)
                .with_remedy("set this machine's clock: R2 refuses a signature more than 15 minutes off"),
            (401 | 403, _) => CliError::Auth(said)
                .because(Reason::CredentialRefused)
                .with_remedy(format!(
                    "the R2 API token needs Object Read & Write on the bucket {bucket}; store a new one with \
                     `{CMD} hosting set-r2 --access-key-id <ID> --stdin`"
                )),
            (404, _) => CliError::Upstream(said).with_remedy(format!(
                "check the account id and the bucket name (`{CMD} hosting status`); meta uses R2's default \
                 endpoint, which does not reach a bucket in the EU or FedRAMP jurisdiction"
            )),
            _ => CliError::Upstream(said),
        }
    }
}

/// An answer to try again after.
fn transient(resp: &HttpResponse) -> bool {
    matches!(resp.status, 429 | 500 | 502 | 503 | 504)
}

/// The whole length of what a GET or HEAD answered: the `Content-Length`,
/// or a partial answer's total in its `Content-Range`.
fn served(resp: &HttpResponse) -> Option<u64> {
    let total = match resp.status {
        200 => resp.header_value("content-length"),
        206 => resp
            .header_value("content-range")
            .and_then(|v| v.rsplit_once('/'))
            .map(|(_, total)| total),
        _ => None,
    };
    total.and_then(|v| v.trim().parse().ok())
}

fn size(served: Option<u64>) -> String {
    served.map_or("no size".to_string(), |n| format!("{n} bytes"))
}

/// A test's pause between tries is a millisecond; otherwise 2 s, then 4 s.
fn pause(attempt: u32) -> Duration {
    if crate::store::hermetic() && std::env::var_os(crate::commands::posts::TEST_POLL_ENV).is_some() {
        return Duration::from_millis(1);
    }
    Duration::from_secs(1 << attempt)
}

/// What a bucket's lifecycle rules do to meta's objects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    /// An enabled rule deletes them this many days after upload.
    Expires(u64),
    /// No rule deletes them: they stay until someone deletes them.
    None,
    /// The rules could not be read (an Object Read & Write token may not
    /// read the bucket's settings), with why.
    Unreadable(String),
}

/// The fewest `Expiration` days of the enabled rules in a
/// `LifecycleConfiguration` that cover every key under `key_prefix`: the
/// rule's prefix (in its `Filter` or on its own) is empty or a leading part
/// of `key_prefix`, and it filters on nothing else. A rule on a longer
/// prefix, or limited by a tag or an object size, may leave a video, so it
/// does not count.
pub fn expiry_days(xml: &str, key_prefix: &str) -> Option<u64> {
    xml.split("<Rule>")
        .skip(1)
        .filter_map(|rule| {
            let rule = rule.split("</Rule>").next().unwrap_or("");
            let narrowed = ["<Tag>", "<ObjectSizeGreaterThan>", "<ObjectSizeLessThan>"]
                .iter()
                .any(|t| rule.contains(t));
            if narrowed {
                return None;
            }
            let enabled = xml_text(rule, "Status").as_deref() == Some("Enabled");
            let prefix = xml_text(rule, "Prefix").unwrap_or_default();
            let expiration = xml_text(rule, "Expiration")?;
            let days: u64 = xml_text(&expiration, "Days")?.trim().parse().ok()?;
            (enabled && key_prefix.starts_with(&prefix)).then_some(days)
        })
        .min()
}

/// The text of the first `<tag>` in an S3 XML answer, unescaped.
fn xml_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find(&format!("</{tag}>"))?;
    let text = xml[start..end]
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    Some(text.chars().filter(|c| !c.is_control()).take(300).collect())
}

/// What became of a video put in the bucket.
#[derive(Debug)]
pub struct Hosted {
    pub key: String,
    /// What Threads is given to fetch it from.
    pub address: Address,
    /// Whether this run sent the file; `false` when the bucket held it.
    pub uploaded: bool,
}

/// Put the video at `path`, whose checksums the post's checks took as `fp`,
/// in the bucket unless it is there already, then check that the address
/// Threads will fetch serves it: a signed link made after the upload, or
/// the public address where the bucket has one. `probe` maps the public
/// address to the one read (itself, or a test's).
pub fn host_video<T: Transport>(
    bucket: &Bucket<'_, T>,
    probe: impl Fn(&str) -> String,
    path: &Path,
    fp: &Fingerprint,
    note: impl Fn(&str),
) -> Result<Hosted, CliError> {
    let (ext, content_type) = file_type(path);
    let key = fp.key(ext);
    let uploaded = match bucket.head(&key)? {
        Some(h) if h.reusable(fp, now()) => {
            note(&format!("R2 already holds {key}; sending nothing."));
            false
        }
        _ => {
            note(&format!(
                "Uploading {} ({} KB) to R2 as {key}.",
                path.display(),
                fp.len / 1024
            ));
            bucket.put(&key, path, content_type, fp)?;
            true
        }
    };
    let address = match public_url(bucket.settings, &key) {
        Some(url) => {
            check_public(bucket.transport, &probe(&url), &url, fp.len)?;
            Address::Public(url)
        }
        None => {
            let link = bucket.link(&key);
            bucket.check_link(&link, &key, Some(fp.len))?;
            Address::Signed(link)
        }
    };
    Ok(Hosted { key, address, uploaded })
}

/// Check that `shown`, read at `probe`, serves `len` bytes: a HEAD, or a
/// one-byte GET when the host takes no HEAD. Threads fetches the video from
/// there, so an address that does not answer is an error before Threads is
/// asked: exit 5, reason [`NOT_PUBLIC`].
pub fn check_public<T: Transport>(transport: &T, probe: &str, shown: &str, len: u64) -> Result<(), CliError> {
    let fail = |why: String, remedy: &str| {
        CliError::Upstream(format!(
            "the public address {shown} {why}; Threads could not fetch the video"
        ))
        .because(NOT_PUBLIC)
        .with_remedy(remedy.to_string())
    };
    let off = format!(
        "turn on the bucket's public access (R2 > the bucket > Settings > Public Development URL > Enable, or \
         a custom domain), and check that it is the address `{CMD} hosting status` shows"
    );
    let elsewhere = format!(
        "check that --public-url is this bucket's public address (`{CMD} hosting status`; R2 > the bucket > \
         Settings)"
    );
    let mut attempt = 0;
    loop {
        attempt += 1;
        let ask = |method: &str| {
            HttpRequest::new(method, probe)
                .user_agent(BIN, env!("CARGO_PKG_VERSION"))
                .timeout(Duration::from_secs(30))
        };
        let mut resp = block_on(transport.send(ask("HEAD")))
            .map_err(|e| fail(format!("did not answer ({})", e.message()), &elsewhere))?;
        if matches!(resp.status, 405 | 501) {
            resp = block_on(transport.send(ask("GET").header("Range", "bytes=0-0")))
                .map_err(|e| fail(format!("did not answer ({})", e.message()), &elsewhere))?;
        }
        match (resp.status, served(&resp)) {
            (200 | 206, Some(n)) if n == len => return Ok(()),
            (200 | 206, n) => {
                return Err(fail(
                    format!("serves {} where the file has {len}", size(n)),
                    "a cache in front of the bucket may hold an older answer; purge it, then post again",
                ));
            }
            (401 | 403, _) => return Err(fail(format!("answered {}", resp.status), &off)),
            (s, _) if (s == 404 || s == 429 || s >= 500) && attempt < ATTEMPTS => {
                std::thread::sleep(pause(attempt));
            }
            (404, _) => return Err(fail("answered 404".into(), &elsewhere)),
            (s, _) => return Err(fail(format!("answered {s}"), &elsewhere)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_follow_the_rfcs() {
        // RFC 1321's and FIPS 180-2's test strings.
        let fp = Fingerprint::of_bytes(b"abc");
        assert_eq!(fp.md5, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            fp.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(Fingerprint::of_bytes(b"").md5, "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(fp.key("mp4"), "threads/ba7816bf8f01cfea.mp4");
    }

    #[test]
    fn a_file_reads_as_its_bytes_do() {
        let p = std::env::temp_dir().join(format!("meta-r2-fp-{}.mp4", std::process::id()));
        let bytes: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&p, &bytes).unwrap();
        assert_eq!(Fingerprint::of_file(&p).unwrap(), Fingerprint::of_bytes(&bytes));
        let _ = std::fs::remove_file(&p);
        assert_eq!(file_type(Path::new("a.MOV")), ("mov", "video/quicktime"));
        assert_eq!(file_type(Path::new("a.mp4")), ("mp4", "video/mp4"));
    }

    #[test]
    fn an_object_is_reused_only_when_it_is_the_file_and_fresh() {
        let fp = Fingerprint::of_bytes(b"abc");
        let now = 1_800_000_000;
        let head = Head {
            len: Some(3),
            etag: Some(fp.md5.clone()),
            modified: Some(now - 3600),
        };
        assert!(head.reusable(&fp, now));
        assert!(
            !Head {
                len: Some(4),
                ..head.clone()
            }
            .reusable(&fp, now),
            "another size"
        );
        assert!(
            !Head {
                etag: Some("d41d8cd98f00b204e9800998ecf8427e".into()),
                ..head.clone()
            }
            .reusable(&fp, now),
            "another MD5"
        );
        assert!(
            !Head {
                etag: Some("0123456789abcdef0123456789abcdef-2".into()),
                ..head.clone()
            }
            .reusable(&fp, now),
            "a multipart ETag proves nothing"
        );
        assert!(!Head {
            etag: None,
            ..head.clone()
        }
        .reusable(&fp, now));
        assert!(
            !Head {
                modified: Some(now - REUSE_WITHIN),
                ..head.clone()
            }
            .reusable(&fp, now),
            "near its lifecycle deletion"
        );
        assert!(!Head { modified: None, ..head }.reusable(&fp, now));
    }

    /// Answers a PUT with the body's MD5 as its ETag, and counts requests.
    struct Store(std::cell::Cell<usize>);

    impl Transport for Store {
        async fn send(&self, request: HttpRequest) -> Result<HttpResponse, CliError> {
            self.0.set(self.0.get() + 1);
            let md5 = Fingerprint::of_bytes(request.bytes.as_deref().unwrap_or_default()).md5;
            let mut resp = HttpResponse::new(200, "");
            resp.headers.push(("etag".into(), format!("\"{md5}\"")));
            Ok(resp)
        }
    }

    #[test]
    fn only_the_file_that_was_checked_is_sent() {
        let dir = std::env::temp_dir().join(format!("meta-r2-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cabin.mp4");
        std::fs::write(&path, b"checked").unwrap();
        let fp = Fingerprint::of_file(&path).unwrap();
        let settings = R2Settings {
            account_id: "abcdefabcdefabcdabcdefabcdefabcd".into(),
            bucket: "example-threads-videos".into(),
            public_url: None,
        };
        let creds = R2Credentials {
            access_key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
        };
        let transport = Store(std::cell::Cell::new(0));
        let bucket = Bucket::new(&transport, "https://r2.example.com".into(), &settings, &creds);
        bucket.put(&fp.key("mp4"), &path, "video/mp4", &fp).unwrap();
        assert_eq!(transport.0.get(), 1);

        // The same length, other content: refused before anything is sent.
        std::fs::write(&path, b"changed").unwrap();
        let e = bucket.put(&fp.key("mp4"), &path, "video/mp4", &fp).unwrap_err();
        assert_eq!((e.exit_code(), transport.0.get()), (2, 1), "{e:?}");
        assert!(e.message().contains("changed after meta checked it"), "{e:?}");

        // A file over the bucket's limit: refused as well.
        let over = Fingerprint {
            len: MAX_HOSTED_BYTES + 1,
            ..fp
        };
        let e = bucket.put("threads/x.mp4", &path, "video/mp4", &over).unwrap_err();
        assert_eq!((e.exit_code(), transport.0.get()), (2, 1), "{e:?}");
        assert!(e.message().contains("101 MB; meta puts at most 100 MB"), "{e:?}");
        assert_eq!(too_large(MAX_HOSTED_BYTES), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_request_that_fails_does_not_quote_its_signed_link() {
        let settings = R2Settings {
            account_id: "abcdefabcdefabcdabcdefabcdefabcd".into(),
            bucket: "example-threads-videos".into(),
            public_url: None,
        };
        let creds = R2Credentials {
            access_key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
        };
        // A port nothing listens on: bound, then let go.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .unwrap()
            .port();
        let transport = pk_cli_http::BlockingTransport::new().unwrap();
        let bucket = Bucket::new(&transport, format!("http://127.0.0.1:{port}"), &settings, &creds);
        let link = bucket.link("threads/x.mp4");
        assert!(link.expose().contains("X-Amz-Signature="));
        let e = bucket.check_link(&link, "threads/x.mp4", Some(1)).unwrap_err();
        assert_eq!(e.exit_code(), 5);
        let said = format!("{e:?} {}", e.to_json());
        assert!(!said.contains("X-Amz") && !said.contains("threads/x.mp4"), "{said}");
    }

    #[test]
    fn a_lifecycle_rule_covers_the_prefix_or_not() {
        let rule = |prefix: &str, status: &str, days: u64| {
            format!(
                "<Rule><ID>r</ID><Filter><Prefix>{prefix}</Prefix></Filter><Status>{status}</Status>\
                 <Expiration><Days>{days}</Days></Expiration></Rule>"
            )
        };
        let xml = |rules: &[String]| format!("<LifecycleConfiguration>{}</LifecycleConfiguration>", rules.concat());
        assert_eq!(expiry_days(&xml(&[rule("", "Enabled", 1)]), KEY_PREFIX), Some(1));
        assert_eq!(
            expiry_days(&xml(&[rule("threads/", "Enabled", 2)]), KEY_PREFIX),
            Some(2)
        );
        assert_eq!(expiry_days(&xml(&[rule("other/", "Enabled", 1)]), KEY_PREFIX), None);
        assert_eq!(expiry_days(&xml(&[rule("thr", "Enabled", 1)]), KEY_PREFIX), Some(1));
        assert_eq!(
            expiry_days(&xml(&[rule("threads/2027/", "Enabled", 1)]), KEY_PREFIX),
            None
        );
        assert_eq!(expiry_days(&xml(&[rule("", "Disabled", 1)]), KEY_PREFIX), None);
        assert_eq!(
            expiry_days(
                &xml(&[rule("", "Enabled", 7), rule("threads/", "Enabled", 1)]),
                KEY_PREFIX
            ),
            Some(1)
        );
        // A rule also limited by a tag or a size may leave a video.
        let narrowed = |filter: &str| {
            format!(
                "<Rule><ID>n</ID><Filter><And><Prefix>threads/</Prefix>{filter}</And></Filter>\
                 <Status>Enabled</Status><Expiration><Days>1</Days></Expiration></Rule>"
            )
        };
        for filter in [
            "<Tag><Key>keep</Key><Value>no</Value></Tag>",
            "<ObjectSizeGreaterThan>1024</ObjectSizeGreaterThan>",
            "<ObjectSizeLessThan>1024</ObjectSizeLessThan>",
        ] {
            assert_eq!(expiry_days(&xml(&[narrowed(filter)]), KEY_PREFIX), None, "{filter}");
        }
        assert_eq!(
            expiry_days(
                &xml(&[
                    narrowed("<Tag><Key>k</Key><Value>v</Value></Tag>"),
                    rule("", "Enabled", 3)
                ]),
                KEY_PREFIX
            ),
            Some(3)
        );
        // A rule that only aborts multipart uploads deletes nothing.
        let abort = "<Rule><ID>m</ID><Status>Enabled</Status><AbortIncompleteMultipartUpload>\
                     <DaysAfterInitiation>7</DaysAfterInitiation></AbortIncompleteMultipartUpload></Rule>";
        assert_eq!(expiry_days(&xml(&[abort.to_string()]), KEY_PREFIX), None);
    }

    #[test]
    fn http_dates_and_xml_read() {
        assert_eq!(http_date("Thu, 01 Jan 1970 00:00:01 GMT"), Some(1));
        assert_eq!(http_date("yesterday"), None);
        let xml = "<Error><Code>SignatureDoesNotMatch</Code><Message>a &amp; b</Message></Error>";
        assert_eq!(xml_text(xml, "Code").as_deref(), Some("SignatureDoesNotMatch"));
        assert_eq!(xml_text(xml, "Message").as_deref(), Some("a & b"));
        assert_eq!(xml_text(xml, "Key"), None);
    }
}
