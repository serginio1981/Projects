//! Enrollment (UC-20): generates the device key pair and a certificate signing request (CSR)
//! locally, exchanges a one-time enrollment token and the CSR with the control plane, and keeps
//! the returned certificate and trust store.
//!
//! Route (proposal of `docs/09-nube.md`): `POST {base}/device/enroll`. The JSON bodies below are
//! **this crate's proposal** (the control plane does not exist yet and no contract defines
//! them):
//!
//! ```text
//! request:  { "enrollment_token", "tenant_id", "device_id", "csr_pem" }
//! response: { "certificate_pem", "ca_pem", "trust": { "keys": [ { "key_id", "public_key_hex", "usages" } ] } }
//! ```
//!
//! Key: ECDSA P-256 (`docs/08-iot-dispositivo-y-flota.md`, section 2.1). Subject `CN=device_id`,
//! `O=tenant_id`, SAN URI `urn:starkpel:tenant:{tenant_id}:device:{device_id}` (the control
//! plane fixes the subject; the request only proposes it). The private key never leaves the
//! table and is written with mode 0600 on Unix.

use std::path::{Path, PathBuf};

use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, SanType};
use serde::{Deserialize, Serialize};
use starkpel_core::ids::{DeviceId, TenantId};
use thiserror::Error;

use crate::config::{HttpConfig, TrustStore};
use crate::persist::{self, PersistError};

/// File names inside the identity directory.
pub const KEY_FILE: &str = "device.key.pem";
/// Device certificate chain.
pub const CERT_FILE: &str = "device.crt.pem";
/// CA that authenticates the servers.
pub const CA_FILE: &str = "ca.pem";
/// Trust store.
pub const TRUST_FILE: &str = "trust.json";

/// Enrollment failed.
#[derive(Debug, Error)]
pub enum EnrollError {
    /// Key or CSR generation failed.
    #[error("key/CSR generation: {0}")]
    Crypto(#[from] rcgen::Error),
    /// The exchange failed.
    #[error("enrollment request: {0}")]
    Http(String),
    /// The control plane refused (status code and body excerpt).
    #[error("enrollment refused: HTTP {status}: {body}")]
    Refused {
        /// Status.
        status: u16,
        /// Start of the body.
        body: String,
    },
    /// The response is not usable.
    #[error("invalid enrollment response: {0}")]
    InvalidResponse(String),
    /// Files could not be written.
    #[error(transparent)]
    Persist(#[from] PersistError),
}

/// A key pair and its CSR, both PEM.
#[derive(Debug, Clone)]
pub struct CsrBundle {
    /// PKCS#8 private key (secret: never logged, never sent).
    pub key_pem: String,
    /// PKCS#10 request.
    pub csr_pem: String,
}

/// Generates an ECDSA P-256 key pair and a CSR with the proposed subject.
pub fn generate_csr(tenant: &TenantId, device: &DeviceId) -> Result<CsrBundle, EnrollError> {
    let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, device.as_str());
    dn.push(DnType::OrganizationName, tenant.as_str());
    params.distinguished_name = dn;
    let uri = format!("urn:starkpel:tenant:{tenant}:device:{device}");
    params.subject_alt_names = vec![SanType::URI(uri.try_into()?)];
    let csr = params.serialize_request(&key)?;
    Ok(CsrBundle {
        key_pem: key.serialize_pem(),
        csr_pem: csr.pem()?,
    })
}

#[derive(Debug, Serialize)]
struct EnrollRequest<'a> {
    enrollment_token: &'a str,
    tenant_id: &'a TenantId,
    device_id: &'a DeviceId,
    csr_pem: &'a str,
}

/// Body of a successful enrollment.
#[derive(Debug, Clone, Deserialize)]
pub struct EnrollResponse {
    /// Device certificate chain (PEM).
    pub certificate_pem: String,
    /// CA certificate(s) that authenticate the broker and the API (PEM).
    pub ca_pem: String,
    /// Tenant and platform public keys with their usages.
    pub trust: TrustStore,
}

/// Paths of a stored identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// Private key.
    pub key_pem: PathBuf,
    /// Certificate chain.
    pub cert_pem: PathBuf,
    /// Server CA.
    pub ca_pem: PathBuf,
    /// Trust store.
    pub trust: PathBuf,
}

impl Identity {
    /// The files inside `dir`.
    #[must_use]
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            key_pem: dir.join(KEY_FILE),
            cert_pem: dir.join(CERT_FILE),
            ca_pem: dir.join(CA_FILE),
            trust: dir.join(TRUST_FILE),
        }
    }

    /// Loads the stored trust store.
    pub fn load_trust(&self) -> Result<Option<TrustStore>, PersistError> {
        persist::load_json(&self.trust)
    }
}

/// Runs the enrollment exchange and stores the identity in `dir`. The token is sent once and
/// never stored. The enrollment endpoint is authenticated by the server certificate only
/// (`config.ca_pem`), as the docs propose.
pub async fn enroll(
    http: &reqwest::Client,
    config: &HttpConfig,
    tenant: &TenantId,
    device: &DeviceId,
    enrollment_token: &str,
    dir: &Path,
) -> Result<Identity, EnrollError> {
    let csr = generate_csr(tenant, device)?;
    let response = http
        .post(config.url("device/enroll"))
        .json(&EnrollRequest {
            enrollment_token,
            tenant_id: tenant,
            device_id: device,
            csr_pem: &csr.csr_pem,
        })
        .send()
        .await
        .map_err(|e| EnrollError::Http(e.to_string()))?;
    let status = response.status();
    let body = response
        .bytes()
        .await
        .map_err(|e| EnrollError::Http(e.to_string()))?;
    if !status.is_success() {
        let excerpt: String = String::from_utf8_lossy(&body).chars().take(200).collect();
        return Err(EnrollError::Refused {
            status: status.as_u16(),
            body: excerpt,
        });
    }
    let answer: EnrollResponse = serde_json::from_slice(&body)
        .map_err(|e| EnrollError::InvalidResponse(e.to_string()))?;
    if !answer.certificate_pem.contains("-----BEGIN CERTIFICATE-----")
        || !answer.ca_pem.contains("-----BEGIN CERTIFICATE-----")
    {
        return Err(EnrollError::InvalidResponse(
            "certificate_pem and ca_pem must hold PEM certificates".into(),
        ));
    }
    answer
        .trust
        .ring()
        .map_err(|e| EnrollError::InvalidResponse(format!("trust store: {e}")))?;

    persist::ensure_dir(dir)?;
    let identity = Identity::in_dir(dir);
    write_secret(&identity.key_pem, csr.key_pem.as_bytes())?;
    persist::write_atomic(&identity.cert_pem, answer.certificate_pem.as_bytes())?;
    persist::write_atomic(&identity.ca_pem, answer.ca_pem.as_bytes())?;
    persist::save_json(&identity.trust, &answer.trust)?;
    Ok(identity)
}

/// Writes a secret file readable only by the service user (Unix mode 0600).
fn write_secret(path: &Path, bytes: &[u8]) -> Result<(), PersistError> {
    persist::write_atomic(path, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(PersistError::io("restrict key permissions", path))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csr_is_p256_with_the_proposed_subject() {
        let tenant = TenantId::new("acme").unwrap();
        let device = DeviceId::new("table-01").unwrap();
        let bundle = generate_csr(&tenant, &device).unwrap();
        assert!(bundle.key_pem.contains("BEGIN PRIVATE KEY"));
        let parsed = rcgen::CertificateSigningRequestParams::from_pem(&bundle.csr_pem).unwrap();
        let dn = &parsed.params.distinguished_name;
        assert_eq!(
            dn.get(&DnType::CommonName),
            Some(&rcgen::DnValue::Utf8String("table-01".into()))
        );
        assert_eq!(
            dn.get(&DnType::OrganizationName),
            Some(&rcgen::DnValue::Utf8String("acme".into()))
        );
        assert_eq!(
            parsed.params.subject_alt_names,
            vec![SanType::URI(
                "urn:starkpel:tenant:acme:device:table-01".try_into().unwrap()
            )]
        );
        assert_eq!(
            parsed.public_key.algorithm(),
            &rcgen::PKCS_ECDSA_P256_SHA256
        );
    }
}
