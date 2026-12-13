//! Agent configuration, trust store and HTTP client construction.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use starkpel_core::common::Channel;
use starkpel_core::crypto::{KeyRing, KeyRingError, KeyUsage};
use starkpel_core::ids::{DeviceId, KeyId, Semver, TargetTriple, TenantId};
use thiserror::Error;

use crate::backoff::BackoffConfig;
use crate::clock::ClockConfig;
use crate::queue::QueueConfig;
use crate::shadow::ShadowDefaults;

/// PEM files of the device identity for mutual TLS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsFiles {
    /// CA certificate(s) that sign the server certificate (PEM).
    pub ca_pem: PathBuf,
    /// Device certificate chain (PEM). `None` for server-only TLS.
    pub client_cert_pem: Option<PathBuf>,
    /// Device private key (PEM, PKCS#8). Required with `client_cert_pem`.
    pub client_key_pem: Option<PathBuf>,
}

/// MQTT connection settings.
#[derive(Debug, Clone, PartialEq)]
pub struct MqttConfig {
    /// Broker host name or address.
    pub host: String,
    /// Broker port.
    pub port: u16,
    /// TLS (with client certificate for mTLS); `None` for plain TCP (development and tests
    /// only).
    pub tls: Option<TlsFiles>,
    /// Keep-alive (contract: 30 s).
    pub keep_alive: Duration,
    /// Reconnection back-off.
    pub backoff: BackoffConfig,
    /// Seed of the back-off jitter. `None` (the default) derives it from the random boot id;
    /// inject a fixed value for deterministic tests.
    pub backoff_seed: Option<u64>,
    /// Largest incoming packet accepted by the client. Larger payloads than the contract
    /// maximum (64 KiB) but below this are discarded and counted; packets above it close the
    /// connection (rumqttc behaviour).
    pub max_incoming_packet: usize,
    /// Queued messages in flight (unacknowledged) at once.
    pub inflight_window: u16,
}

impl MqttConfig {
    /// Defaults for `host:port` without TLS.
    #[must_use]
    pub fn plain(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            tls: None,
            keep_alive: Duration::from_secs(u64::from(starkpel_core::mqtt::KEEP_ALIVE_S)),
            backoff: BackoffConfig::default(),
            backoff_seed: None,
            max_incoming_packet: 1024 * 1024,
            inflight_window: 16,
        }
    }
}

/// How the device authenticates to the control-plane HTTP API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpAuth {
    /// No credentials (tests, or a gateway that authenticates by network).
    None,
    /// Static bearer token (development).
    Bearer(String),
    /// Client certificate (mTLS): PEM with the certificate chain and the PKCS#8 key.
    ClientCertificate {
        /// Certificate chain (PEM).
        cert_pem: PathBuf,
        /// Private key (PEM).
        key_pem: PathBuf,
    },
}

/// Control-plane HTTP settings (case bundles, session logs, diagnostics, enrollment).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpConfig {
    /// Base URL, e.g. `https://control.example/api/v1`. Routes are appended to it.
    pub base_url: String,
    /// Extra CA certificate (PEM) trusted for HTTPS. The client trusts **only** the roots
    /// given here (no built-in roots).
    pub ca_pem: Option<PathBuf>,
    /// Authentication.
    pub auth: HttpAuth,
    /// Timeout of one request.
    pub request_timeout: Duration,
    /// Accept `http://` URLs (development and tests only).
    pub allow_http: bool,
}

impl HttpConfig {
    /// Settings for `base_url` with defaults.
    #[must_use]
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            ca_pem: None,
            auth: HttpAuth::None,
            request_timeout: Duration::from_secs(60),
            allow_http: false,
        }
    }

    /// Joins a route to the base URL.
    #[must_use]
    pub fn url(&self, route: &str) -> String {
        format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            route.trim_start_matches('/')
        )
    }
}

/// Why the HTTP client could not be built.
#[derive(Debug, Error)]
pub enum HttpSetupError {
    /// A PEM file could not be read.
    #[error("cannot read {path}: {source}")]
    Read {
        /// File.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// reqwest refused the configuration.
    #[error("http client: {0}")]
    Client(#[from] reqwest::Error),
    /// The base URL uses `http://` but plain HTTP is not allowed.
    #[error("base URL must use https:// (allow_http is false)")]
    PlainHttp,
}

/// Builds the HTTP client (rustls, only the configured roots).
pub fn build_http_client(config: &HttpConfig) -> Result<reqwest::Client, HttpSetupError> {
    if !config.allow_http && !config.base_url.starts_with("https://") {
        return Err(HttpSetupError::PlainHttp);
    }
    let read = |path: &PathBuf| {
        std::fs::read(path).map_err(|source| HttpSetupError::Read {
            path: path.clone(),
            source,
        })
    };
    let mut builder = reqwest::Client::builder()
        .use_rustls_tls()
        .tls_built_in_root_certs(false)
        .https_only(!config.allow_http)
        .timeout(config.request_timeout)
        .connect_timeout(Duration::from_secs(10))
        .no_proxy();
    if let Some(ca) = &config.ca_pem {
        for cert in reqwest::Certificate::from_pem_bundle(&read(ca)?)? {
            builder = builder.add_root_certificate(cert);
        }
    }
    match &config.auth {
        HttpAuth::None => {}
        HttpAuth::Bearer(token) => {
            let mut headers = reqwest::header::HeaderMap::new();
            let mut value = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|_| HttpSetupError::Read {
                    path: PathBuf::from("<bearer token>"),
                    source: std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "token is not a valid header value",
                    ),
                })?;
            value.set_sensitive(true);
            headers.insert(reqwest::header::AUTHORIZATION, value);
            builder = builder.default_headers(headers);
        }
        HttpAuth::ClientCertificate { cert_pem, key_pem } => {
            let mut pem = read(cert_pem)?;
            pem.push(b'\n');
            pem.extend_from_slice(&read(key_pem)?);
            builder = builder.identity(reqwest::Identity::from_pem(&pem)?);
        }
    }
    Ok(builder.build()?)
}

/// One trusted public key (serializable form of a [`KeyRing`] entry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedKey {
    /// Key identifier.
    pub key_id: KeyId,
    /// Ed25519 public key, 64 hexadecimal characters.
    pub public_key_hex: String,
    /// Permitted usages.
    pub usages: Vec<KeyUsage>,
}

/// The tenant trust store, as configured or received at enrollment. [`KeyRing`] is built from
/// it whenever a verifier needs one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustStore {
    /// Keys.
    pub keys: Vec<TrustedKey>,
}

impl TrustStore {
    /// Builds the key ring (fails on a degenerate or duplicate key).
    pub fn ring(&self) -> Result<KeyRing, KeyRingError> {
        let mut ring = KeyRing::new();
        for key in &self.keys {
            ring.insert_hex(key.key_id.clone(), &key.public_key_hex, &key.usages)?;
        }
        Ok(ring)
    }
}

/// Everything the agent needs to run.
#[derive(Debug, Clone)]
pub struct AgentConfig {
    /// Tenant of the table.
    pub tenant_id: TenantId,
    /// Table identifier; also the MQTT client id.
    pub device_id: DeviceId,
    /// Root of the agent's persistent state.
    pub data_dir: PathBuf,
    /// Version of the agent (presence) and of the installed software.
    pub agent_version: Semver,
    /// Release channel.
    pub channel: Channel,
    /// Build target of this table (OTA `target`).
    pub target: TargetTriple,
    /// MQTT.
    pub mqtt: MqttConfig,
    /// Control-plane HTTP; `None` disables case download, uploads and diagnostics upload.
    pub http: Option<HttpConfig>,
    /// Store-and-forward queue.
    pub queue: QueueConfig,
    /// Clock policy.
    pub clock: ClockConfig,
    /// Settings before any desired state.
    pub shadow_defaults: ShadowDefaults,
    /// Trusted keys (tickets, bundles, OTA).
    pub trust: TrustStore,
    /// Minimum interval between two `reported` publications (contract: at most one per
    /// second).
    pub reported_min_interval: Duration,
    /// How often pending session logs are looked for and uploads retried.
    pub session_upload_interval: Duration,
    /// Remembered command ids (at least 256).
    pub command_memory: usize,
    /// Accept `http://` OTA artifact URLs (development).
    pub ota_allow_http: bool,
}

impl AgentConfig {
    /// A configuration with defaults for everything but identity, storage and broker.
    #[must_use]
    pub fn new(
        tenant_id: TenantId,
        device_id: DeviceId,
        data_dir: PathBuf,
        agent_version: Semver,
        target: TargetTriple,
        mqtt: MqttConfig,
    ) -> Self {
        Self {
            tenant_id,
            device_id,
            data_dir,
            agent_version,
            channel: Channel::Stable,
            target,
            mqtt,
            http: None,
            queue: QueueConfig::default(),
            clock: ClockConfig::default(),
            shadow_defaults: ShadowDefaults::default(),
            trust: TrustStore::default(),
            reported_min_interval: Duration::from_secs(1),
            session_upload_interval: Duration::from_secs(30),
            command_memory: 512,
            ota_allow_http: false,
        }
    }
}
