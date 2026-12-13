//! HTTP transfers other than case bundles: session-log upload, diagnostics upload and OTA
//! artifact download.
//!
//! Routes (proposal of `docs/09-nube.md`; configurable base URL):
//!
//! ```text
//! PUT {base}/device/sessions/{session_id}/log     body: the session log file
//! PUT {base}/device/diagnostics/{cmd_id}          body: the diagnostic archive
//! ```
//!
//! Every upload carries `X-Content-SHA256` (hex of the body) so the server can check it. A log
//! is reported as uploaded to the [`SessionSource`] **only** after a 2xx response.

use std::path::Path;

use sha2::{Digest, Sha256};
use starkpel_core::ids::CanonicalUuid;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::config::HttpConfig;
use crate::traits::{PendingSessionLog, SessionSource};

/// Header with the SHA-256 (hex) of an uploaded body.
pub const CONTENT_SHA256_HEADER: &str = "x-content-sha256";

/// A transfer failed.
#[derive(Debug, Error)]
pub enum TransferError {
    /// Network or protocol error.
    #[error("{route}: {message}")]
    Network {
        /// Route or URL.
        route: String,
        /// Detail.
        message: String,
    },
    /// The server answered with a non-success status.
    #[error("{route}: HTTP {status}")]
    Status {
        /// Route or URL.
        route: String,
        /// Status code.
        status: u16,
    },
    /// Local file error.
    #[error("{op}: {source}")]
    Io {
        /// Operation.
        op: &'static str,
        /// Cause.
        source: std::io::Error,
    },
    /// The body is larger than allowed.
    #[error("{route}: body larger than {max} bytes")]
    TooLarge {
        /// Route or URL.
        route: String,
        /// Limit.
        max: u64,
    },
}

impl TransferError {
    /// True when the disk is full.
    #[must_use]
    pub fn is_storage_full(&self) -> bool {
        matches!(self, TransferError::Io { source, .. }
            if matches!(source.kind(), std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded))
    }
}

async fn put(
    http: &reqwest::Client,
    config: &HttpConfig,
    route: &str,
    body: Vec<u8>,
    content_type: &str,
) -> Result<(), TransferError> {
    let digest = hex::encode(Sha256::digest(&body));
    let response = http
        .put(config.url(route))
        .header(reqwest::header::CONTENT_TYPE, content_type)
        .header(CONTENT_SHA256_HEADER, digest)
        .body(body)
        .send()
        .await
        .map_err(|e| TransferError::Network {
            route: route.to_owned(),
            message: error_chain(&e),
        })?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(TransferError::Status {
            route: route.to_owned(),
            status: response.status().as_u16(),
        })
    }
}

/// Uploads one session log and, on success, tells the source.
///
/// The file is read into memory (session logs of the MVP are small; streaming is a declared
/// limit).
pub async fn upload_session_log(
    http: &reqwest::Client,
    config: &HttpConfig,
    source: &dyn SessionSource,
    log: &PendingSessionLog,
) -> Result<(), TransferError> {
    let mut body = Vec::new();
    tokio::fs::File::open(&log.path)
        .await
        .map_err(|source| TransferError::Io {
            op: "open session log",
            source,
        })?
        .read_to_end(&mut body)
        .await
        .map_err(|source| TransferError::Io {
            op: "read session log",
            source,
        })?;
    let route = format!("device/sessions/{}/log", log.session_id);
    put(http, config, &route, body, "application/x-ndjson").await?;
    source
        .mark_uploaded(&log.session_id)
        .map_err(|message| TransferError::Io {
            op: "record upload",
            source: std::io::Error::other(message),
        })
}

/// Uploads a diagnostic archive for command `cmd_id`.
pub async fn upload_diagnostics(
    http: &reqwest::Client,
    config: &HttpConfig,
    cmd_id: CanonicalUuid,
    archive: Vec<u8>,
) -> Result<(), TransferError> {
    put(
        http,
        config,
        &format!("device/diagnostics/{cmd_id}"),
        archive,
        "application/octet-stream",
    )
    .await
}

/// `error: source: source…`: reqwest's own message ("error sending request for url") hides
/// the cause, which is what an operator needs.
pub(crate) fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

/// Downloads `url` into `path` (replacing it), refusing bodies above `max` bytes.
pub async fn download(
    http: &reqwest::Client,
    url: &str,
    path: &Path,
    max: u64,
) -> Result<u64, TransferError> {
    let mut response = http
        .get(url)
        .send()
        .await
        .map_err(|e| TransferError::Network {
            route: url.to_owned(),
            message: error_chain(&e),
        })?;
    if !response.status().is_success() {
        return Err(TransferError::Status {
            route: url.to_owned(),
            status: response.status().as_u16(),
        });
    }
    let mut file = tokio::fs::File::create(path)
        .await
        .map_err(|source| TransferError::Io {
            op: "create download file",
            source,
        })?;
    let mut written = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(|e| TransferError::Network {
        route: url.to_owned(),
        message: error_chain(&e),
    })? {
        written += chunk.len() as u64;
        if written > max {
            return Err(TransferError::TooLarge {
                route: url.to_owned(),
                max,
            });
        }
        file.write_all(&chunk)
            .await
            .map_err(|source| TransferError::Io {
                op: "write download file",
                source,
            })?;
    }
    file.flush().await.map_err(|source| TransferError::Io {
        op: "flush download file",
        source,
    })?;
    file.sync_all().await.map_err(|source| TransferError::Io {
        op: "sync download file",
        source,
    })?;
    Ok(written)
}
