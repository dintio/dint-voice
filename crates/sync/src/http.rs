use std::time::Duration;

use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};

use crate::hash::ContentHash;
use crate::target::{CommitMeta, SyncTarget};
use crate::{Result, SyncError};

/// tus-like resumable upload over HTTP(S).
///
/// Protocol (relative to `base`, which ends in `/`):
/// * `HEAD <hash>` → `404` unknown; `200` with `Upload-Offset` and
///   `Upload-Length`, plus `Upload-Complete: true` once committed.
/// * `POST .` with `Upload-Length` and `Dint-Hash: <blake3>` → `201` creates the upload.
/// * `PATCH <hash>` with `Upload-Offset` and
///   `Content-Type: application/offset+octet-stream` → `204` with the new
///   `Upload-Offset`; `409` (with the server's `Upload-Offset`) on a mismatch.
/// * `POST <hash>/commit` with [`CommitMeta`] as JSON → `2xx`; `422` hash mismatch.
///
/// Status mapping: 401/403/400/404/410/413/422 are permanent; 408/425/429/5xx and
/// network errors are transient. The bearer token comes from the keychain (via the host).
pub struct HttpTarget {
    base: String,
    client: Client,
    token: Option<String>,
}

pub const TUS_VERSION: &str = "1.0.0";

impl HttpTarget {
    pub fn new(base: &str, token: Option<String>) -> Result<Self> {
        Self::with_timeout(base, token, Duration::from_secs(60))
    }

    pub fn with_timeout(base: &str, token: Option<String>, timeout: Duration) -> Result<Self> {
        let parsed = reqwest::Url::parse(base).map_err(|e| SyncError::InvalidUrl(format!("{base}: {e}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(SyncError::InvalidUrl(format!("{base}: scheme must be http(s)")));
        }
        let base = if base.ends_with('/') { base.to_owned() } else { format!("{base}/") };
        let client = Client::builder()
            .timeout(timeout)
            .connect_timeout(Duration::from_secs(15))
            .user_agent(concat!("dint-voice/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| SyncError::Permanent(format!("http client: {e}")))?;
        Ok(Self { base, client, token })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    fn send(&self, rb: reqwest::blocking::RequestBuilder) -> Result<Response> {
        let rb = rb.header("Tus-Resumable", TUS_VERSION);
        let rb = match &self.token {
            Some(t) => rb.bearer_auth(t),
            None => rb,
        };
        rb.send().map_err(|e| SyncError::Transient(redact(&e.to_string())))
    }

    fn head(&self, hash: &ContentHash) -> Result<Option<(u64, bool)>> {
        let r = self.send(self.client.head(self.url(&hash.to_hex())))?;
        match r.status() {
            StatusCode::NOT_FOUND => Ok(None),
            s if s.is_success() => {
                let offset = header_u64(&r, "Upload-Offset").unwrap_or(0);
                let complete = r
                    .headers()
                    .get("Upload-Complete")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v == "true");
                Ok(Some((offset, complete)))
            }
            s => Err(status_error(s, "HEAD")),
        }
    }
}

fn header_u64(r: &Response, name: &str) -> Option<u64> {
    r.headers().get(name)?.to_str().ok()?.trim().parse().ok()
}

fn status_error(s: StatusCode, what: &str) -> SyncError {
    let msg = format!("{what}: HTTP {s}");
    if s.is_server_error() || matches!(s.as_u16(), 408 | 425 | 429) {
        SyncError::Transient(msg)
    } else {
        SyncError::Permanent(msg)
    }
}

/// Error text from reqwest includes the URL; strip query strings (could hold tokens).
fn redact(s: &str) -> String {
    match s.find('?') {
        Some(i) => format!("{}?…", &s[..i]),
        None => s.to_owned(),
    }
}

impl SyncTarget for HttpTarget {
    fn id(&self) -> String {
        self.base.clone()
    }

    fn has(&self, hash: &ContentHash) -> Result<bool> {
        Ok(self.head(hash)?.is_some_and(|(_, complete)| complete))
    }

    fn offset(&self, hash: &ContentHash, size: u64) -> Result<u64> {
        if let Some((offset, _)) = self.head(hash)? {
            return Ok(offset);
        }
        let r = self.send(
            self.client
                .post(self.base.clone())
                .header("Upload-Length", size.to_string())
                .header("Dint-Hash", hash.to_hex()),
        )?;
        match r.status() {
            s if s.is_success() => Ok(header_u64(&r, "Upload-Offset").unwrap_or(0)),
            s => Err(status_error(s, "POST")),
        }
    }

    fn put_chunk(&self, hash: &ContentHash, offset: u64, bytes: &[u8]) -> Result<u64> {
        let r = self.send(
            self.client
                .patch(self.url(&hash.to_hex()))
                .header("Upload-Offset", offset.to_string())
                .header("Content-Type", "application/offset+octet-stream")
                .body(bytes.to_vec()),
        )?;
        match r.status() {
            StatusCode::CONFLICT => match header_u64(&r, "Upload-Offset") {
                Some(expected) => Err(SyncError::OffsetMismatch { expected }),
                None => {
                    let expected = self.head(hash)?.map_or(0, |(o, _)| o);
                    Err(SyncError::OffsetMismatch { expected })
                }
            },
            s if s.is_success() => Ok(header_u64(&r, "Upload-Offset").unwrap_or(offset + bytes.len() as u64)),
            s => Err(status_error(s, "PATCH")),
        }
    }

    fn commit(&self, meta: &CommitMeta) -> Result<()> {
        let r = self.send(
            self.client
                .post(self.url(&format!("{}/commit", meta.hash.to_hex())))
                .header("Content-Type", "application/json")
                .body(serde_json::to_vec(meta)?),
        )?;
        match r.status() {
            s if s.is_success() => Ok(()),
            s => Err(status_error(s, "commit")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_validation_and_status_mapping() {
        assert!(matches!(HttpTarget::new("ftp://x/", None), Err(SyncError::InvalidUrl(_))));
        assert!(matches!(HttpTarget::new("not a url", None), Err(SyncError::InvalidUrl(_))));
        assert_eq!(HttpTarget::new("https://h/files", None).unwrap().id(), "https://h/files/");
        assert!(status_error(StatusCode::SERVICE_UNAVAILABLE, "x").is_transient());
        assert!(status_error(StatusCode::TOO_MANY_REQUESTS, "x").is_transient());
        assert!(!status_error(StatusCode::UNAUTHORIZED, "x").is_transient());
        assert_eq!(
            redact("error sending request for url (https://h/f?token=abc)"),
            "error sending request for url (https://h/f?…"
        );
    }
}
