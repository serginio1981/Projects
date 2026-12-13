//! Loading a case bundle for the edge process: the public-key file of the signer and the
//! verification of `starkpel-scene` (`specs/case-bundle.md`, section 6).

use std::path::Path;

use serde_json::Value;
use sha2::{Digest, Sha256};
use starkpel_core::crypto::{KeyRing, KeyUsage};
use starkpel_core::ids::KeyId;
use starkpel_scene::{load_bundle, CaseData, LoadPolicy};
use thiserror::Error;

/// Why a bundle or a key could not be used.
#[derive(Debug, Error)]
pub enum BundleLoadError {
    /// The key file could not be read or parsed.
    #[error("public key file {path}: {reason}")]
    Key {
        /// File.
        path: String,
        /// What is wrong.
        reason: String,
    },
    /// The bundle failed a verification step.
    #[error("bundle {path}: {reason}")]
    Bundle {
        /// Directory.
        path: String,
        /// Error of `starkpel-scene`.
        reason: String,
    },
}

/// `key_id` of a raw public key given without one: `ed25519-` + the first 32 hexadecimal
/// characters of its SHA-256 (the rule of the case pipeline).
#[must_use]
pub fn derived_key_id(public_key: &[u8; 32]) -> String {
    let digest = Sha256::digest(public_key);
    format!("ed25519-{}", &hex::encode(digest)[..32])
}

/// Reads a public key file into a key ring with usage `bundle`. Accepted formats (those the
/// case pipeline writes): `<name>.pub.json` (`key_id`, `algorithm` = `ed25519`,
/// `public_key_hex`, optional `usage`) or a text file with 64 hexadecimal characters (its
/// `key_id` is derived with [`derived_key_id`]).
///
/// # Errors
/// [`BundleLoadError::Key`].
pub fn read_public_key(path: &Path) -> Result<KeyRing, BundleLoadError> {
    let err = |reason: String| BundleLoadError::Key {
        path: path.display().to_string(),
        reason,
    };
    let bytes = std::fs::read(path).map_err(|e| err(e.to_string()))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| err("not UTF-8 text".to_owned()))?
        .trim();
    let (key_id, hex_value) = if text.starts_with('{') {
        let doc: Value = serde_json::from_str(text).map_err(|e| err(e.to_string()))?;
        if doc.get("algorithm").and_then(Value::as_str) != Some("ed25519") {
            return Err(err("algorithm must be \"ed25519\"".to_owned()));
        }
        if let Some(usage) = doc.get("usage").and_then(Value::as_array) {
            if !usage.iter().any(|u| u.as_str() == Some("bundle")) {
                return Err(err("the key is not allowed to sign bundles".to_owned()));
            }
        }
        let hex_value = doc
            .get("public_key_hex")
            .and_then(Value::as_str)
            .ok_or_else(|| err("missing public_key_hex".to_owned()))?
            .to_owned();
        let key_id = doc.get("key_id").and_then(Value::as_str).map(str::to_owned);
        (key_id, hex_value)
    } else {
        (None, text.to_owned())
    };
    let mut raw = [0u8; 32];
    if hex_value.len() != 64 || hex::decode_to_slice(&hex_value, &mut raw).is_err() {
        return Err(err("the key must be 64 hexadecimal characters".to_owned()));
    }
    let key_id = key_id.unwrap_or_else(|| derived_key_id(&raw));
    let key_id = KeyId::new(key_id).map_err(|e| err(e.to_string()))?;
    let mut ring = KeyRing::new();
    ring.insert(key_id, &raw, &[KeyUsage::Bundle])
        .map_err(|e| err(e.to_string()))?;
    Ok(ring)
}

/// Loads and verifies a bundle. With a key file the signature is required; without one the
/// development policy applies (the case is marked as not verified).
///
/// # Errors
/// See [`BundleLoadError`].
pub fn load_case(dir: &Path, pubkey: Option<&Path>) -> Result<CaseData, BundleLoadError> {
    let (ring, policy) = match pubkey {
        Some(p) => (read_public_key(p)?, LoadPolicy::signed()),
        None => (KeyRing::new(), LoadPolicy::allow_unsigned()),
    };
    load_bundle(dir, &ring, &policy).map_err(|e| BundleLoadError::Bundle {
        path: dir.display().to_string(),
        reason: e.to_string(),
    })
}
