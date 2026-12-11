//! AWS Signature Version 4 for S3's API, as Cloudflare R2 takes it
//! (`AWS4-HMAC-SHA256`, a single-chunk payload with its SHA-256 in
//! `x-amz-content-sha256`).
//!
//! The signature covers the method, the path, the query, every header the
//! request carries when it is signed (and `host`, which the transport adds)
//! and the payload's hash. A header added after signing, such as the
//! `User-Agent`, is sent unsigned.
//!
//! [`presign`] puts the signature in the URL instead: a link that makes its
//! one request, with no other credential, until it expires. [`redact`]
//! takes such a link out of a text. The tests check both signers against
//! the examples AWS publishes for S3, signature for signature.

use hmac::{Hmac, KeyInit, Mac};
use pk_cli_core::transport::HttpRequest;
use pk_cli_secrets::Secret;
use sha2::{Digest, Sha256};

/// The SHA-256 of an empty payload, the hash a GET or HEAD sends.
pub const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// A signed link's payload hash: whoever uses it sends the payload.
const UNSIGNED_PAYLOAD: &str = "UNSIGNED-PAYLOAD";

const ALGORITHM: &str = "AWS4-HMAC-SHA256";

/// An S3 API key pair.
pub struct Credentials<'a> {
    pub access_key_id: &'a str,
    pub secret_access_key: &'a str,
}

/// Where a signature applies: the region and service of its credential
/// scope (`auto` and `s3` for R2).
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub region: &'a str,
    pub service: &'a str,
}

/// Lower-case hex.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(data.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// S3's URI encoding: every byte but `A-Z a-z 0-9 - . _ ~` as `%XX`, and `/`
/// kept as it is when `keep_slash` (an object key in a path).
pub fn uri_encode(s: &str, keep_slash: bool) -> String {
    encode_bytes(s.as_bytes(), keep_slash)
}

fn encode_bytes(bytes: &[u8], keep_slash: bool) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        let plain = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') || (keep_slash && b == b'/');
        if plain {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `%XX` sequences as their bytes; anything else, a `%` without two hex
/// digits after it included, as it is.
fn uri_decode(s: &str) -> Vec<u8> {
    fn nibble(b: u8) -> Option<u8> {
        (b as char).to_digit(16).map(|d| d as u8)
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let pair = (b[i] == b'%')
            .then(|| Some((nibble(*b.get(i + 1)?)?, nibble(*b.get(i + 2)?)?)))
            .flatten();
        match pair {
            Some((hi, lo)) => {
                out.push(hi << 4 | lo);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    out
}

/// An absolute URL's host (with its port, as the `Host` header carries it),
/// its path, and its query string.
pub fn split_url(url: &str) -> (String, String, String) {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let rest = rest.split('#').next().unwrap_or("");
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h).to_string();
    let after = &rest[end..];
    let (path, query) = after.split_once('?').unwrap_or((after, ""));
    let path = if path.is_empty() { "/" } else { path };
    (host, path.to_string(), query.to_string())
}

/// A query string in canonical form: each name and value decoded, encoded
/// again the S3 way, and sorted by name, then value. A name with no `=` has
/// an empty value.
pub fn canonical_query(query: &str) -> String {
    let mut pairs: Vec<(String, String)> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (n, v) = p.split_once('=').unwrap_or((p, ""));
            (encode_bytes(&uri_decode(n), false), encode_bytes(&uri_decode(v), false))
        })
        .collect();
    pairs.sort();
    pairs
        .iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// The canonical request, and the names of the headers it signs
/// (`host;x-amz-date;…`). `path` is the path as sent (already URI-encoded);
/// `headers` are the request's headers, `host` among them.
pub fn canonical_request(
    method: &str,
    path: &str,
    query: &str,
    headers: &[(String, String)],
    payload_hash: &str,
) -> (String, String) {
    let mut h: Vec<(String, String)> = headers
        .iter()
        .map(|(n, v)| {
            let value = v.split_whitespace().collect::<Vec<_>>().join(" ");
            (n.trim().to_ascii_lowercase(), value)
        })
        .collect();
    h.sort_by(|a, b| a.0.cmp(&b.0));
    let canonical_headers: String = h.iter().map(|(n, v)| format!("{n}:{v}\n")).collect();
    let signed = h.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(";");
    let text = format!(
        "{}\n{path}\n{}\n{canonical_headers}\n{signed}\n{payload_hash}",
        method.to_ascii_uppercase(),
        canonical_query(query)
    );
    (text, signed)
}

/// `<date>/<region>/<service>/aws4_request`.
pub fn credential_scope(date: &str, scope: Scope<'_>) -> String {
    format!("{date}/{}/{}/aws4_request", scope.region, scope.service)
}

pub fn string_to_sign(amz_date: &str, credential_scope: &str, canonical_request: &str) -> String {
    format!(
        "{ALGORITHM}\n{amz_date}\n{credential_scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    )
}

/// The signature of `string_to_sign` with the key derived from the secret,
/// the day, the region and the service.
pub fn signature(secret: &str, date: &str, scope: Scope<'_>, string_to_sign: &str) -> String {
    let k_date = hmac(format!("AWS4{secret}").as_bytes(), date);
    let k_region = hmac(&k_date, scope.region);
    let k_service = hmac(&k_region, scope.service);
    let k_signing = hmac(&k_service, "aws4_request");
    hex(&hmac(&k_signing, string_to_sign))
}

/// `req` signed at `amz_date` (`YYYYMMDDTHHMMSSZ`): `x-amz-date` and
/// `x-amz-content-sha256` added, then `Authorization` over them, `host` and
/// every header `req` already carries.
pub fn sign(
    req: HttpRequest,
    creds: &Credentials<'_>,
    scope: Scope<'_>,
    amz_date: &str,
    payload_hash: &str,
) -> HttpRequest {
    let req = req
        .header("x-amz-date", amz_date)
        .header("x-amz-content-sha256", payload_hash);
    let (host, path, query) = split_url(&req.url);
    let mut headers = vec![("host".to_string(), host)];
    headers.extend(req.headers.iter().cloned());
    let (canonical, signed) = canonical_request(&req.method, &path, &query, &headers, payload_hash);
    // `YYYYMMDD`, the first 8 of `amz_date`'s ASCII ([`amz_date`] makes it).
    let date = amz_date.get(..8).unwrap_or(amz_date);
    let cs = credential_scope(date, scope);
    let sig = signature(
        creds.secret_access_key,
        date,
        scope,
        &string_to_sign(amz_date, &cs, &canonical),
    );
    req.header(
        "Authorization",
        format!(
            "{ALGORITHM} Credential={}/{cs},SignedHeaders={signed},Signature={sig}",
            creds.access_key_id
        ),
    )
}

/// A link that makes `method` of `url` (with no query of its own) for
/// `expires` seconds from `amz_date`, without the key: SigV4 in the query,
/// over the method, the path, the query and `host`. Any other method, or a
/// changed query, is refused. It is a credential until it expires, so it is
/// a [`Secret`].
pub fn presign(
    method: &str,
    url: &str,
    creds: &Credentials<'_>,
    scope: Scope<'_>,
    amz_date: &str,
    expires: u32,
) -> Secret {
    let (host, path, _) = split_url(url);
    let date = amz_date.get(..8).unwrap_or(amz_date);
    let cs = credential_scope(date, scope);
    let query = canonical_query(&format!(
        "X-Amz-Algorithm={ALGORITHM}&X-Amz-Credential={}&X-Amz-Date={amz_date}&X-Amz-Expires={expires}\
         &X-Amz-SignedHeaders=host",
        uri_encode(&format!("{}/{cs}", creds.access_key_id), false)
    ));
    let (canonical, _) = canonical_request(method, &path, &query, &[("host".into(), host)], UNSIGNED_PAYLOAD);
    let sig = signature(
        creds.secret_access_key,
        date,
        scope,
        &string_to_sign(amz_date, &cs, &canonical),
    );
    Secret::new(format!("{url}?{query}&X-Amz-Signature={sig}"))
}

/// `text` with every signed link in it replaced by `[signed link]`: for
/// text from a service that was given one, which may quote it, encoded or
/// cut short. Every `X-Amz-` parameter is in the link's query, so the whole
/// word around one goes.
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_inclusive(char::is_whitespace) {
        if word.to_ascii_lowercase().contains("x-amz-") {
            out.push_str("[signed link]");
            out.extend(word.chars().last().filter(|c| c.is_whitespace()));
        } else {
            out.push_str(word);
        }
    }
    out
}

/// The time as SigV4 writes it: `YYYYMMDDTHHMMSSZ`, UTC.
pub fn amz_date(t: jiff::Timestamp) -> String {
    t.strftime("%Y%m%dT%H%M%SZ").to_string()
}

#[cfg(test)]
mod tests {
    //! AWS's S3 API Reference, "Signature Calculations for the Authorization
    //! Header: Transferring Payload in a Single Chunk", section "Examples",
    //! and "Authenticating Requests: Using Query Parameters", "An Example":
    //! their example keys, requests and published signatures.

    use super::*;

    const AKID: &str = "AKIAIOSFODNN7EXAMPLE";
    const SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
    const WHEN: &str = "20130524T000000Z";
    const US_EAST_1: Scope<'static> = Scope {
        region: "us-east-1",
        service: "s3",
    };

    fn signed(req: HttpRequest, payload_hash: &str) -> String {
        let creds = Credentials {
            access_key_id: AKID,
            secret_access_key: SECRET,
        };
        let req = sign(req, &creds, US_EAST_1, WHEN, payload_hash);
        req.header_value("Authorization").unwrap().to_string()
    }

    #[test]
    fn get_object_matches_aws_s_example() {
        let req = HttpRequest::get("https://examplebucket.s3.amazonaws.com/test.txt").header("Range", "bytes=0-9");
        let (canonical, _) = canonical_request(
            "GET",
            "/test.txt",
            "",
            &[
                ("host".into(), "examplebucket.s3.amazonaws.com".into()),
                ("Range".into(), "bytes=0-9".into()),
                ("x-amz-content-sha256".into(), EMPTY_SHA256.into()),
                ("x-amz-date".into(), WHEN.into()),
            ],
            EMPTY_SHA256,
        );
        let sts = string_to_sign(WHEN, &credential_scope("20130524", US_EAST_1), &canonical);
        assert!(
            sts.ends_with("\n7344ae5b7ee6c3e7e6b0fe0640412a37625d1fbfff95c48bbb2dc43964946972"),
            "{sts}"
        );
        assert_eq!(
            signed(req, EMPTY_SHA256),
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request,\
             SignedHeaders=host;range;x-amz-content-sha256;x-amz-date,\
             Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    #[test]
    fn put_object_matches_aws_s_example() {
        let body = "Welcome to Amazon S3.";
        let hash = sha256_hex(body.as_bytes());
        assert_eq!(hash, "44ce7dd67c959e0d3524ffac1771dfbba87d2b6b4b4e99e42034a8b803f8b072");
        let path = uri_encode("/test$file.text", true);
        assert_eq!(path, "/test%24file.text");
        let req = HttpRequest::new("PUT", format!("https://examplebucket.s3.amazonaws.com{path}"))
            .header("Date", "Fri, 24 May 2013 00:00:00 GMT")
            .header("x-amz-storage-class", "REDUCED_REDUNDANCY")
            .body(body);
        assert_eq!(
            signed(req, &hash),
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request,\
             SignedHeaders=date;host;x-amz-content-sha256;x-amz-date;x-amz-storage-class,\
             Signature=98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd"
        );
    }

    #[test]
    fn a_query_is_canonical_as_in_aws_s_examples() {
        // GET Bucket lifecycle: a name with no value.
        let req = HttpRequest::get("https://examplebucket.s3.amazonaws.com/?lifecycle");
        assert!(signed(req, EMPTY_SHA256)
            .ends_with("Signature=fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543"));
        // List objects: two parameters, sorted.
        let req = HttpRequest::get("https://examplebucket.s3.amazonaws.com/?prefix=J&max-keys=2");
        assert!(signed(req, EMPTY_SHA256)
            .ends_with("Signature=34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"));
    }

    #[test]
    fn a_signed_link_matches_aws_s_example() {
        let creds = Credentials {
            access_key_id: AKID,
            secret_access_key: SECRET,
        };
        let url = "https://examplebucket.s3.amazonaws.com/test.txt";
        let link = presign("GET", url, &creds, US_EAST_1, WHEN, 86400);
        assert_eq!(
            link.expose(),
            "https://examplebucket.s3.amazonaws.com/test.txt?X-Amz-Algorithm=AWS4-HMAC-SHA256\
             &X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20130524%2Fus-east-1%2Fs3%2Faws4_request\
             &X-Amz-Date=20130524T000000Z&X-Amz-Expires=86400&X-Amz-SignedHeaders=host\
             &X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
        );
        // A link for another method is another link, and neither shows.
        let head = presign("HEAD", url, &creds, US_EAST_1, WHEN, 86400);
        assert_ne!(link.expose(), head.expose());
        assert!(!format!("{link:?} {link}").contains("Amz"));
    }

    #[test]
    fn a_signed_link_is_taken_out_of_a_text() {
        let creds = Credentials {
            access_key_id: AKID,
            secret_access_key: SECRET,
        };
        let link = presign("GET", "https://h.example.com/a.mp4", &creds, US_EAST_1, WHEN, 60);
        let link = link.expose();
        let encoded = uri_encode(link, false);
        let cut = &link[..link.len() - 30];
        for quoted in [link, &encoded, cut, &link.to_lowercase(), &link.replace('&', "\\u0026")] {
            assert_eq!(
                redact(&format!("Could not fetch {quoted} (code 1)\nTry again")),
                "Could not fetch [signed link] (code 1)\nTry again"
            );
        }
        let plain = "No  link\there: https://h.example.com/a.mp4?x=1 ";
        assert_eq!(redact(plain), plain);
    }

    #[test]
    fn encoding_is_s3_s_byte_for_byte() {
        assert_eq!(uri_encode("threads/a b~c.mp4", true), "threads/a%20b~c.mp4");
        assert_eq!(uri_encode("threads/", false), "threads%2F");
        assert_eq!(uri_encode("caf\u{e9}", false), "caf%C3%A9");
        assert_eq!(uri_encode("100%", false), "100%25");
        // A query is decoded, then encoded again: what was sent encoded
        // stays so, and a bare or broken `%` is a `%` byte.
        assert_eq!(canonical_query("v=caf%C3%A9"), "v=caf%C3%A9");
        assert_eq!(canonical_query("v=caf\u{e9}"), "v=caf%C3%A9");
        assert_eq!(canonical_query("v=100%"), "v=100%25");
        assert_eq!(canonical_query("v=%zz"), "v=%25zz");
        assert_eq!(canonical_query("v=%FF"), "v=%FF");
    }

    #[test]
    fn urls_split_into_host_path_and_query() {
        assert_eq!(
            split_url("http://127.0.0.1:4100/r2/acct/bucket/threads/a.mp4"),
            (
                "127.0.0.1:4100".into(),
                "/r2/acct/bucket/threads/a.mp4".into(),
                String::new()
            )
        );
        assert_eq!(
            split_url("https://h.example.com?list-type=2"),
            ("h.example.com".into(), "/".into(), "list-type=2".into())
        );
        assert_eq!(
            canonical_query("prefix=threads%2F&list-type=2"),
            "list-type=2&prefix=threads%2F"
        );
        assert_eq!(canonical_query("a=b c"), "a=b%20c");
    }

    #[test]
    fn the_date_is_basic_iso_in_utc() {
        let t: jiff::Timestamp = "2013-05-23T19:00:00-05:00".parse().unwrap();
        assert_eq!(amz_date(t), WHEN);
    }
}
