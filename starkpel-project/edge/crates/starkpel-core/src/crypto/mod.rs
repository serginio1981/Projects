//! Hashes, Ed25519 verification, the trust store and signed envelopes
//! (`contracts/specs/signed-documents.md`).
//!
//! Signatures always cover **exact bytes**: verify first, parse afterwards, never re-serialize.
//! This module only verifies; nothing here can sign, and no private key is ever handled.

mod ota;
mod ticket;

use std::collections::BTreeMap;
use std::fmt;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::error::{check, ContractError, Validate};
use crate::ids::KeyId;
use crate::strict_json;

pub use ota::{OtaArtifact, OtaComponent, OtaContext, OtaManifest, OtaRejection};
pub use ticket::{
    accept_ticket, select_session_ticket, RehearsalTicket, TicketDenial, TicketError,
    TicketRejection,
};

/// SHA-256 of `data`.
#[must_use]
pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// SHA-256 of `data` as 64 lower-case hexadecimal characters.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(sha256(data))
}

/// A SHA-256 digest that travels as 64 lower-case hexadecimal characters (`common.sha256_hex`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sha256Hex([u8; 32]);

/// A string that is not 64 lower-case hexadecimal characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a SHA-256 digest is written as exactly 64 lower-case hexadecimal characters")]
pub struct Sha256ParseError;

impl Sha256Hex {
    /// Sixty-four zeros: the `prev` of the first session-log record.
    pub const ZERO: Sha256Hex = Sha256Hex([0; 32]);

    /// Digest of `data`.
    #[must_use]
    pub fn of(data: &[u8]) -> Self {
        Self(sha256(data))
    }

    /// Wraps a digest.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The digest bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Parses 64 lower-case hexadecimal characters (upper case is rejected, as in the contracts).
    pub fn parse(text: &str) -> Result<Self, Sha256ParseError> {
        let ok = text.len() == 64
            && text
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !ok {
            return Err(Sha256ParseError);
        }
        let mut out = [0u8; 32];
        hex::decode_to_slice(text, &mut out).map_err(|_| Sha256ParseError)?;
        Ok(Self(out))
    }

    /// The 64-character lower-case hexadecimal form.
    #[must_use]
    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }
}

impl fmt::Display for Sha256Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for Sha256Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha256Hex({})", self.to_hex())
    }
}

impl std::str::FromStr for Sha256Hex {
    type Err = Sha256ParseError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for Sha256Hex {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Sha256Hex {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// A string that is not canonical unpadded base64url.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("not canonical base64url (alphabet A-Z a-z 0-9 - _, no padding, zero spare bits)")]
pub struct Base64UrlError;

/// Strict base64url decoder (`specs/signed-documents.md`, section 5): rejects padding, the
/// standard alphabet (`+`, `/`), whitespace, impossible lengths and non-zero spare bits.
pub fn base64url_decode(text: &str) -> Result<Vec<u8>, Base64UrlError> {
    URL_SAFE_NO_PAD.decode(text).map_err(|_| Base64UrlError)
}

/// Encodes bytes as unpadded base64url.
#[must_use]
pub fn base64url_encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Why a detached signature was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum SignatureError {
    /// The 32 bytes are not the encoding of a curve point.
    #[error("public key is not a point of the curve")]
    InvalidPublicKey,
    /// The public key has small order; such keys are never trusted.
    #[error("public key has small order")]
    WeakPublicKey,
    /// The signature is not 64 bytes long.
    #[error("signature must be 64 bytes")]
    InvalidSignatureLength,
    /// The signature does not verify for this message and key.
    #[error("signature does not verify")]
    Mismatch,
}

fn load_public_key(bytes: &[u8; 32]) -> Result<VerifyingKey, SignatureError> {
    let key = VerifyingKey::from_bytes(bytes).map_err(|_| SignatureError::InvalidPublicKey)?;
    if key.is_weak() {
        return Err(SignatureError::WeakPublicKey);
    }
    Ok(key)
}

fn verify_with(key: &VerifyingKey, message: &[u8], signature: &[u8]) -> Result<(), SignatureError> {
    let signature =
        Signature::from_slice(signature).map_err(|_| SignatureError::InvalidSignatureLength)?;
    // `verify_strict` also rejects small-order `R` and non-canonical encodings, so that the
    // outcome does not depend on library leniency.
    key.verify_strict(message, &signature)
        .map_err(|_| SignatureError::Mismatch)
}

/// Verifies a detached Ed25519 signature (pure, no pre-hash, no context) over `message`.
///
/// This is the mechanism of `manifest.sig` in a case bundle: 64 raw bytes over the exact bytes
/// of `manifest.json`. Small-order public keys are rejected.
pub fn verify_detached(
    public_key: &[u8; 32],
    message: &[u8],
    signature: &[u8],
) -> Result<(), SignatureError> {
    verify_with(&load_public_key(public_key)?, message, signature)
}

str_enum! {
    /// What a key of the trust store may sign.
    pub enum KeyUsage {
        /// Rehearsal tickets.
        Ticket => "ticket",
        /// Case bundle manifests (`manifest.sig`).
        Bundle => "bundle",
        /// OTA manifests.
        Ota => "ota",
    }
}

/// Why a key was not added to the trust store.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KeyRingError {
    /// The key is not a curve point or has small order (`specs/signed-documents.md`, section 4).
    #[error("key `{key_id}` rejected: {reason}")]
    RejectedKey {
        /// Identifier the key was offered under.
        key_id: String,
        /// Why it is not acceptable.
        reason: SignatureError,
    },
    /// The store already has a key with this identifier.
    #[error("key id `{0}` is already in the trust store")]
    DuplicateKeyId(String),
    /// A key without permitted usages would be useless and is probably a mistake.
    #[error("key `{0}` has no permitted usage")]
    NoUsages(String),
    /// The textual form of the key is not 64 hexadecimal characters.
    #[error("key `{0}` is not 32 bytes of hexadecimal")]
    InvalidEncoding(String),
}

/// Why the trust store did not accept a signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum VerifyError {
    /// No key with that identifier and the required usage.
    #[error("unknown_key")]
    UnknownKey,
    /// The key exists but the signature does not verify.
    #[error("signature_invalid")]
    SignatureInvalid,
}

impl VerifyError {
    /// The contract code (`unknown_key`, `signature_invalid`).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            VerifyError::UnknownKey => "unknown_key",
            VerifyError::SignatureInvalid => "signature_invalid",
        }
    }
}

struct KeyEntry {
    key: VerifyingKey,
    usages: Vec<KeyUsage>,
}

/// The trust store: `key_id` → public key and permitted usages.
///
/// Degenerate keys (not on the curve, small order) are rejected when they are loaded, so a
/// signature made with one of them is reported as [`VerifyError::UnknownKey`].
#[derive(Default)]
pub struct KeyRing {
    keys: BTreeMap<KeyId, KeyEntry>,
}

impl fmt::Debug for KeyRing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.keys.iter().map(|(id, e)| (id.as_str(), &e.usages)))
            .finish()
    }
}

impl KeyRing {
    /// An empty store: every verification fails with `unknown_key`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a public key with its permitted usages.
    pub fn insert(
        &mut self,
        key_id: KeyId,
        public_key: &[u8; 32],
        usages: &[KeyUsage],
    ) -> Result<(), KeyRingError> {
        if usages.is_empty() {
            return Err(KeyRingError::NoUsages(key_id.into()));
        }
        if self.keys.contains_key(&key_id) {
            return Err(KeyRingError::DuplicateKeyId(key_id.into()));
        }
        let key = load_public_key(public_key).map_err(|reason| KeyRingError::RejectedKey {
            key_id: key_id.as_str().to_owned(),
            reason,
        })?;
        let mut unique = Vec::with_capacity(usages.len());
        for usage in usages {
            if !unique.contains(usage) {
                unique.push(*usage);
            }
        }
        self.keys.insert(
            key_id,
            KeyEntry {
                key,
                usages: unique,
            },
        );
        Ok(())
    }

    /// Adds a public key given as 64 hexadecimal characters.
    pub fn insert_hex(
        &mut self,
        key_id: KeyId,
        public_key_hex: &str,
        usages: &[KeyUsage],
    ) -> Result<(), KeyRingError> {
        let mut bytes = [0u8; 32];
        if public_key_hex.len() != 64 || hex::decode_to_slice(public_key_hex, &mut bytes).is_err() {
            return Err(KeyRingError::InvalidEncoding(key_id.into()));
        }
        self.insert(key_id, &bytes, usages)
    }

    /// Number of keys.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// True when the store has no keys.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// True when `key_id` is present and may be used for `usage`.
    #[must_use]
    pub fn allows(&self, key_id: &KeyId, usage: KeyUsage) -> bool {
        self.keys
            .get(key_id)
            .is_some_and(|e| e.usages.contains(&usage))
    }

    /// Verifies `signature` over `message` with the key `key_id`, which must have `usage`.
    ///
    /// A key without the required usage is treated as unknown; no other key is ever tried.
    pub fn verify(
        &self,
        key_id: &KeyId,
        usage: KeyUsage,
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), VerifyError> {
        let entry = self
            .keys
            .get(key_id)
            .filter(|e| e.usages.contains(&usage))
            .ok_or(VerifyError::UnknownKey)?;
        verify_with(&entry.key, message, signature).map_err(|_| VerifyError::SignatureInvalid)
    }
}

/// Largest decoded payload of a signed envelope, in bytes.
pub const MAX_ENVELOPE_PAYLOAD_BYTES: usize = 65_536;
/// Largest `payload` text (base64url of [`MAX_ENVELOPE_PAYLOAD_BYTES`]).
pub const MAX_ENVELOPE_PAYLOAD_CHARS: usize = 87_382;
/// Length of `sig`: base64url of 64 bytes.
pub const ENVELOPE_SIG_CHARS: usize = 86;

/// Transport envelope of a signed document (`signed-envelope.schema.json`).
///
/// The envelope does not say what it carries; the context does (a ticket in
/// `desired.tickets`, an OTA manifest in `start_ota`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedEnvelope {
    /// Unpadded canonical base64url of the exact JSON bytes that were signed.
    pub payload: String,
    /// Unpadded canonical base64url of the 64-byte Ed25519 signature.
    pub sig: String,
    /// Identifier of the signing key in the verifier's trust store.
    pub key_id: KeyId,
}

/// Why an envelope did not yield its payload.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EnvelopeError {
    /// Step 0: the envelope itself is malformed. There is no per-document code for this: the
    /// message that contains the envelope is invalid as a whole.
    #[error("malformed envelope: {0}")]
    Malformed(ContractError),
    /// Step 1 or 2 failed.
    #[error(transparent)]
    Verify(#[from] VerifyError),
}

impl SignedEnvelope {
    /// Wraps a payload and its signature (both produced elsewhere) for transport.
    #[must_use]
    pub fn from_parts(payload: &[u8], signature: &[u8; 64], key_id: KeyId) -> Self {
        Self {
            payload: base64url_encode(payload),
            sig: base64url_encode(signature),
            key_id,
        }
    }

    /// Verifies the envelope and returns the **exact payload bytes** that were signed.
    ///
    /// Order (`specs/signed-documents.md`, section 5): step 0, the envelope is well formed;
    /// step 1, `key_id` is known and has `usage`; step 2, both members decode with the strict
    /// decoder and the signature verifies. Nothing inside the payload is looked at.
    pub fn verify(&self, ring: &KeyRing, usage: KeyUsage) -> Result<Vec<u8>, EnvelopeError> {
        self.validate().map_err(EnvelopeError::Malformed)?;
        if !ring.allows(&self.key_id, usage) {
            return Err(VerifyError::UnknownKey.into());
        }
        // After step 0 these decodings cannot fail; if they do, the contract says
        // `signature_invalid`.
        let signature = base64url_decode(&self.sig).map_err(|_| VerifyError::SignatureInvalid)?;
        let payload = base64url_decode(&self.payload).map_err(|_| VerifyError::SignatureInvalid)?;
        ring.verify(&self.key_id, usage, &payload, &signature)?;
        Ok(payload)
    }

    /// The payload bytes **without any verification** (strict decoding only). For diagnostics,
    /// for example to report `payload_sha256` of a rejected ticket.
    pub fn payload_bytes_unverified(&self) -> Result<Vec<u8>, Base64UrlError> {
        base64url_decode(&self.payload)
    }
}

impl Validate for SignedEnvelope {
    fn validate(&self) -> Result<(), ContractError> {
        // Decoding with the strict decoder is equivalent to the schema pattern (alphabet, no
        // padding, canonical form); the lengths are checked separately.
        check::ensure(
            self.payload.len() >= 2 && self.payload.len() <= MAX_ENVELOPE_PAYLOAD_CHARS,
            "payload",
            "length must be 2..=87382 characters",
        )?;
        let payload = base64url_decode(&self.payload)
            .map_err(|e| ContractError::new("payload", e.to_string()))?;
        check::ensure(
            payload.len() <= MAX_ENVELOPE_PAYLOAD_BYTES,
            "payload",
            "decodes to more than 65536 bytes",
        )?;
        check::ensure(
            self.sig.len() == ENVELOPE_SIG_CHARS,
            "sig",
            "must be exactly 86 characters (64 bytes)",
        )?;
        base64url_decode(&self.sig)
            .map(|_| ())
            .map_err(|e| ContractError::new("sig", e.to_string()))
    }
}

str_enum! {
    /// Per-document error codes of the verification of a signed document.
    pub enum SignedDocCode {
        UnknownKey => "unknown_key",
        SignatureInvalid => "signature_invalid",
        PayloadInvalid => "payload_invalid",
        UnsupportedFormat => "unsupported_format",
    }
}

/// Why a signed document was not accepted (steps 0 to 5 of the verification).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SignedDocError {
    /// Steps 0 to 2.
    #[error(transparent)]
    Envelope(#[from] EnvelopeError),
    /// Steps 3 and 5: the payload is not strict JSON or does not match its contract.
    #[error("payload_invalid: {0}")]
    PayloadInvalid(String),
    /// Step 4: the format member is not 1.
    #[error("unsupported_format")]
    UnsupportedFormat,
}

impl SignedDocError {
    /// The per-document contract code; `None` for a malformed envelope (step 0), which
    /// invalidates the containing message instead.
    #[must_use]
    pub fn code(&self) -> Option<SignedDocCode> {
        match self {
            SignedDocError::Envelope(EnvelopeError::Malformed(_)) => None,
            SignedDocError::Envelope(EnvelopeError::Verify(VerifyError::UnknownKey)) => {
                Some(SignedDocCode::UnknownKey)
            }
            SignedDocError::Envelope(EnvelopeError::Verify(VerifyError::SignatureInvalid)) => {
                Some(SignedDocCode::SignatureInvalid)
            }
            SignedDocError::PayloadInvalid(_) => Some(SignedDocCode::PayloadInvalid),
            SignedDocError::UnsupportedFormat => Some(SignedDocCode::UnsupportedFormat),
        }
    }
}

/// A document type that travels in a [`SignedEnvelope`].
pub trait SignedDocument: DeserializeOwned + Serialize + Validate {
    /// Usage the signing key must have.
    const USAGE: KeyUsage;
    /// Name of the member that holds the format version (a number of value 1).
    const FORMAT_MEMBER: &'static str;
}

/// A document whose signature was verified, with the exact bytes that were signed.
#[derive(Debug, Clone, PartialEq)]
pub struct Verified<T> {
    /// The parsed document.
    pub document: T,
    /// The exact signed bytes. Store and forward these, never a re-serialization.
    pub payload: Vec<u8>,
    /// SHA-256 of `payload`.
    pub payload_sha256: Sha256Hex,
    /// Key that signed it.
    pub key_id: KeyId,
}

/// Verifies an envelope and parses the document it carries (steps 0 to 5 of
/// `specs/signed-documents.md`, section 5). Context checks (step 6) are methods of each
/// document type.
pub fn open_signed<T: SignedDocument>(
    envelope: &SignedEnvelope,
    ring: &KeyRing,
) -> Result<Verified<T>, SignedDocError> {
    let payload = envelope.verify(ring, T::USAGE)?;
    // Step 3: UTF-8 without BOM, strict JSON.
    let value =
        strict_json::parse(&payload).map_err(|e| SignedDocError::PayloadInvalid(e.to_string()))?;
    if !value.is_object() {
        return Err(SignedDocError::PayloadInvalid(
            "the payload is not a JSON object".to_owned(),
        ));
    }
    // Step 4: the format member is a number of value 1 (`1.0` is 1, as for the `const` of the
    // schema); anything else is an unknown format and the rest of the document is not
    // interpreted.
    let format = value
        .get(T::FORMAT_MEMBER)
        .and_then(strict_json::Value::as_number)
        .and_then(strict_json::Number::as_u64_value);
    if format != Some(1) {
        return Err(SignedDocError::UnsupportedFormat);
    }
    // Step 5: the document matches its contract (including dates that exist in the calendar).
    let document: T = strict_json::from_value(&value)
        .map_err(|e| SignedDocError::PayloadInvalid(e.to_string()))?;
    document
        .validate()
        .map_err(|e| SignedDocError::PayloadInvalid(e.to_string()))?;
    Ok(Verified {
        document,
        payload_sha256: Sha256Hex::of(&payload),
        payload,
        key_id: envelope.key_id.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_answers() {
        // FIPS 180 test vectors.
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let digest = Sha256Hex::of(b"abc");
        assert_eq!(digest.to_hex(), sha256_hex(b"abc"));
        assert_eq!(Sha256Hex::parse(&digest.to_hex()).unwrap(), digest);
        assert_eq!(
            serde_json::to_string(&digest).unwrap(),
            format!("\"{}\"", sha256_hex(b"abc"))
        );
        assert_eq!(Sha256Hex::ZERO.to_hex(), "0".repeat(64));
    }

    #[test]
    fn sha256_hex_parsing_is_strict() {
        let good = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(Sha256Hex::parse(good).is_ok());
        for bad in [
            good.to_uppercase(),
            good[..63].to_owned(),
            format!("{good}0"),
            format!("{good}\n"),
            format!(" {}", &good[1..]),
            good.replace('b', "g"),
            String::new(),
        ] {
            assert!(Sha256Hex::parse(&bad).is_err(), "{bad:?}");
            assert!(serde_json::from_value::<Sha256Hex>(serde_json::Value::String(bad)).is_err());
        }
    }

    #[test]
    fn base64url_decoder_is_strict() {
        assert_eq!(base64url_decode("").unwrap(), b"");
        assert_eq!(base64url_decode("AA").unwrap(), [0]);
        assert_eq!(base64url_decode("AAA").unwrap(), [0, 0]);
        assert_eq!(base64url_decode("_-8").unwrap(), [0xff, 0xef]);
        assert_eq!(base64url_encode(&[0xff, 0xef]), "_-8");
        for bad in [
            "A",      // impossible length
            "AA==",   // padding
            "AA=",    // padding
            "AB",     // spare bits not zero
            "AAB",    // spare bits not zero
            "+/8",    // standard alphabet
            "AA\n",   // trailing line feed
            " AA",    // whitespace
            "A A",    // whitespace inside
            "AAAA\r", // carriage return
            "ÀA",     // not ASCII
        ] {
            assert!(base64url_decode(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn key_ring_bookkeeping() {
        let base_point = "5866666666666666666666666666666666666666666666666666666666666666";
        let mut ring = KeyRing::new();
        assert!(ring.is_empty());
        let id = KeyId::new("k1").unwrap();
        assert_eq!(
            ring.insert_hex(id.clone(), base_point, &[]),
            Err(KeyRingError::NoUsages("k1".into()))
        );
        ring.insert_hex(
            id.clone(),
            base_point,
            &[KeyUsage::Ticket, KeyUsage::Ticket],
        )
        .unwrap();
        assert_eq!(ring.len(), 1);
        assert!(ring.allows(&id, KeyUsage::Ticket));
        assert!(!ring.allows(&id, KeyUsage::Ota));
        assert_eq!(
            ring.insert_hex(id.clone(), base_point, &[KeyUsage::Ota]),
            Err(KeyRingError::DuplicateKeyId("k1".into()))
        );
        assert_eq!(
            ring.insert_hex(KeyId::new("k2").unwrap(), "zz", &[KeyUsage::Ota]),
            Err(KeyRingError::InvalidEncoding("k2".into()))
        );
        // A key with the wrong usage is unknown for that usage.
        assert_eq!(
            ring.verify(&id, KeyUsage::Ota, b"m", &[0; 64]),
            Err(VerifyError::UnknownKey)
        );
        assert_eq!(
            ring.verify(&id, KeyUsage::Ticket, b"m", &[0; 64]),
            Err(VerifyError::SignatureInvalid)
        );
        assert_eq!(
            ring.verify(&id, KeyUsage::Ticket, b"m", &[0; 63]),
            Err(VerifyError::SignatureInvalid)
        );
        assert_eq!(VerifyError::UnknownKey.code(), "unknown_key");
    }
}
