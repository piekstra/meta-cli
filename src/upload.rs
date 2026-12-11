//! Sending a video to Meta's upload host (rupload.facebook.com): its bytes,
//! or the address it should fetch them from. The token travels as
//! `Authorization: OAuth`, to an https host or this machine only, with a
//! timeout sized to the file.

use std::time::Duration;

use pk_cli_core::transport::{require_secure_url, HttpRequest, Transport};
use pk_cli_core::{block_on, CliError};
use serde_json::Value;

use crate::{sigv4, BIN};

/// Largest video meta sends: Instagram's Reels limit, 300 MB, is the
/// smallest of the three platforms'.
pub const MAX_VIDEO_BYTES: u64 = 300 * 1024 * 1024;

/// The time a send of `len` bytes gets: two minutes, plus a minute for each
/// 10 MB (a slow uplink of about 1.4 Mbit/s).
pub fn timeout_for(len: u64) -> Duration {
    Duration::from_secs(120 + 60 * len.div_ceil(10 * 1024 * 1024))
}

/// What the upload host answered.
pub struct Answer {
    pub status: u16,
    pub body: Value,
}

/// POST `bytes` to `url` with the upload host's headers: `offset: 0` and
/// `file_size`.
pub fn send_video(transport: &impl Transport, url: &str, token: &str, bytes: Vec<u8>) -> Result<Answer, CliError> {
    send_bytes(transport, url, token, "offset", bytes)
}

/// POST `bytes` to a Graph upload session (`/upload:<id>`), whose offset
/// header is `file_offset`. Its answer carries the file handle, `h`.
pub fn send_file(transport: &impl Transport, url: &str, token: &str, bytes: Vec<u8>) -> Result<Answer, CliError> {
    send_bytes(transport, url, token, "file_offset", bytes)
}

fn send_bytes(
    transport: &impl Transport,
    url: &str,
    token: &str,
    offset: &str,
    bytes: Vec<u8>,
) -> Result<Answer, CliError> {
    let len = bytes.len() as u64;
    let req = request(url, token)?
        .header(offset, "0")
        .header("file_size", len.to_string())
        .header("Content-Type", "application/octet-stream")
        .bytes(bytes)
        .timeout(timeout_for(len));
    send(transport, req)
}

/// POST to `url` asking Meta to fetch the video from `video_url` itself
/// (the `file_url` header), with no body.
pub fn send_hosted(transport: &impl Transport, url: &str, token: &str, video_url: &str) -> Result<Answer, CliError> {
    let req = request(url, token)?
        .header("file_url", video_url)
        .timeout(timeout_for(0));
    send(transport, req)
}

fn request(url: &str, token: &str) -> Result<HttpRequest, CliError> {
    require_secure_url(url)?;
    Ok(HttpRequest::new("POST", url)
        .header("Authorization", format!("OAuth {token}"))
        .header("Accept", "application/json")
        .user_agent(BIN, env!("CARGO_PKG_VERSION")))
}

fn send(transport: &impl Transport, req: HttpRequest) -> Result<Answer, CliError> {
    let resp = block_on(transport.send(req))?;
    let body = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
    Ok(Answer {
        status: resp.status,
        body,
    })
}

impl Answer {
    /// Whether the host took it: a 2xx whose body does not say otherwise.
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status) && self.body["success"] != false && self.body.get("debug_info").is_none()
    }

    /// The host's reason, from the Graph error shape or the upload host's
    /// own (`debug_info{type, message}`).
    pub fn reason(&self) -> String {
        let b = &self.body;
        let msg = b["error"]["message"]
            .as_str()
            .or_else(|| b["debug_info"]["message"].as_str())
            .or_else(|| b["message"].as_str())
            .unwrap_or("no reason given");
        let kind = b["debug_info"]["type"]
            .as_str()
            .map(|t| format!("{t}: "))
            .unwrap_or_default();
        let text: String = sigv4::redact(&format!("{kind}{msg}"))
            .chars()
            .filter(|c| !c.is_control())
            .take(300)
            .collect();
        format!("the upload host answered {}: {text}", self.status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timeout_grows_with_the_file() {
        assert_eq!(timeout_for(0), Duration::from_secs(120));
        assert_eq!(timeout_for(10 * 1024 * 1024), Duration::from_secs(180));
        assert_eq!(timeout_for(10 * 1024 * 1024 + 1), Duration::from_secs(240));
    }

    #[test]
    fn an_answer_is_read_from_either_shape() {
        let ok = Answer {
            status: 200,
            body: serde_json::json!({"success": true}),
        };
        assert!(ok.ok());
        let failed = Answer {
            status: 200,
            body: serde_json::json!({"debug_info": {"retriable": false, "type": "ProcessingFailedError", "message": "x"}}),
        };
        assert!(!failed.ok());
        assert!(failed.reason().contains("ProcessingFailedError: x"));
    }

    #[test]
    fn a_plain_http_host_elsewhere_is_refused() {
        let t = pk_cli_http::BlockingTransport::new().unwrap();
        let e = send_video(&t, "http://upload.example.com/x", "synthetic", vec![0])
            .err()
            .unwrap();
        assert_ne!(e.exit_code(), 0);
    }
}
