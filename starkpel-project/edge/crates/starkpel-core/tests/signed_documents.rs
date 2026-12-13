//! Signed documents end to end with keys generated when the test runs
//! (`contracts/specs/signed-documents.md`): signature checks, the order of the verification
//! steps, the rehearsal ticket (acceptance, validity window with an injected clock, session
//! permit) and the OTA manifest.
//!
//! No private key is stored anywhere: each test draws a fresh one from the operating system.

use std::time::Duration;

use ed25519_dalek::{Signer as _, SigningKey};
use rand::RngCore;
use serde_json::{json, Value};
use starkpel_core::common::CaseRef;
use starkpel_core::crypto::{
    accept_ticket, base64url_encode, open_signed, select_session_ticket, verify_detached,
    EnvelopeError, KeyRing, KeyUsage, OtaComponent, OtaContext, OtaManifest, OtaRejection,
    RehearsalTicket, Sha256Hex, SignatureError, SignedDocCode, SignedEnvelope, TicketDenial,
    TicketError, TicketRejection, VerifyError,
};
use starkpel_core::ids::{
    CaseId, DeviceId, KeyId, Semver, TargetTriple, TenantId, TicketId, UserId,
};
use starkpel_core::time::{ManualWallClock, Timestamp, WallClock};
use starkpel_core::{decode, Validate};

const TENANT: &str = "demo-tenant";
const DEVICE: &str = "table-0001";
const CASE_ID: &str = "0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f";
const MANIFEST_SHA256: &str = "3230366ae65ae7d4acecba1a5296cc5aaeaca68d84d6499887097b5d7b0b25f5";

/// A signer with a key that exists only while the test runs.
struct TestSigner {
    key: SigningKey,
    key_id: KeyId,
}

impl TestSigner {
    fn new(key_id: &str) -> Self {
        let mut seed = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut seed);
        Self {
            key: SigningKey::from_bytes(&seed),
            key_id: KeyId::new(key_id).expect("key id"),
        }
    }

    fn public_key(&self) -> [u8; 32] {
        self.key.verifying_key().to_bytes()
    }

    fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.key.sign(message).to_bytes()
    }

    fn envelope(&self, payload: &[u8]) -> SignedEnvelope {
        SignedEnvelope::from_parts(payload, &self.sign(payload), self.key_id.clone())
    }

    fn ring(&self, usages: &[KeyUsage]) -> KeyRing {
        let mut ring = KeyRing::new();
        ring.insert(self.key_id.clone(), &self.public_key(), usages)
            .expect("a fresh key loads");
        ring
    }
}

fn tenant() -> TenantId {
    TenantId::new(TENANT).expect("tenant id")
}

fn device() -> DeviceId {
    DeviceId::new(DEVICE).expect("device id")
}

fn ts(text: &str) -> Timestamp {
    Timestamp::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
}

fn ticket_value() -> Value {
    json!({
        "ticket_format": 1,
        "ticket_id": "7a1b5c1e-58b1-4a39-8c53-0e6f2f0a9d11",
        "tenant_id": TENANT,
        "device_id": DEVICE,
        "case_id": CASE_ID,
        "case_version": 3,
        "manifest_sha256": MANIFEST_SHA256,
        "authorized_users": [
            {"user_id": "user-0001", "role": "surgeon"},
            {"user_id": "user-0002", "role": "case_engineer"},
        ],
        "scope_note": "Válido para ensayar la resección; no usar para medir.",
        "not_before": "2026-01-15T08:00:00Z",
        "not_after": "2026-01-16T08:00:00Z",
        "issued_at": "2026-01-14T17:00:00Z",
    })
}

fn ticket_bytes(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    let mut value = ticket_value();
    edit(&mut value);
    serde_json::to_vec(&value).expect("ticket JSON")
}

fn loaded_case() -> CaseRef {
    CaseRef {
        case_id: CaseId::parse(CASE_ID).expect("case id"),
        case_version: 3,
        manifest_sha256: Sha256Hex::parse(MANIFEST_SHA256).expect("sha256"),
    }
}

fn accept(signer: &TestSigner, payload: &[u8]) -> Result<RehearsalTicket, TicketRejection> {
    accept_ticket(
        &signer.envelope(payload),
        &signer.ring(&[KeyUsage::Ticket]),
        &tenant(),
        &device(),
    )
    .map(|verified| verified.document)
}

fn rejection_code(outcome: Result<RehearsalTicket, TicketRejection>) -> TicketError {
    match outcome {
        Ok(_) => panic!("the ticket was accepted"),
        Err(rejection) => rejection
            .code()
            .unwrap_or_else(|| panic!("no per-ticket code: {rejection}")),
    }
}

// ---------------------------------------------------------------------------------------------
// Signature
// ---------------------------------------------------------------------------------------------

#[test]
fn a_signed_ticket_is_accepted_with_its_exact_bytes() {
    let signer = TestSigner::new("tenant-signing-2026");
    // Indented, with raw non-ASCII text and a final line feed: all of it is signed.
    let mut payload = serde_json::to_vec_pretty(&ticket_value()).expect("ticket JSON");
    payload.push(b'\n');
    let envelope = signer.envelope(&payload);
    envelope.validate().expect("the envelope is well formed");
    let ring = signer.ring(&[KeyUsage::Ticket]);

    assert_eq!(
        envelope.verify(&ring, KeyUsage::Ticket).expect("verifies"),
        payload
    );
    let verified = accept_ticket(&envelope, &ring, &tenant(), &device()).expect("accepted");
    assert_eq!(
        verified.payload, payload,
        "the exact signed bytes are returned"
    );
    assert_eq!(verified.payload_sha256, Sha256Hex::of(&payload));
    assert_eq!(verified.key_id, signer.key_id);
    assert_eq!(verified.document.case_ref(), loaded_case());
    assert_eq!(verified.document.ticket_format, Default::default());

    // The same value serialized differently has another signature.
    let compact = serde_json::to_vec(&ticket_value()).expect("ticket JSON");
    assert_ne!(compact, payload);
    let reserialised =
        SignedEnvelope::from_parts(&compact, &signer.sign(&payload), signer.key_id.clone());
    assert_eq!(
        reserialised.verify(&ring, KeyUsage::Ticket),
        Err(EnvelopeError::Verify(VerifyError::SignatureInvalid))
    );
    // The envelope travels as JSON and comes back unchanged.
    let wire = serde_json::to_vec(&envelope).expect("envelope JSON");
    assert_eq!(decode::<SignedEnvelope>(&wire).expect("decodes"), envelope);
}

#[test]
fn any_altered_payload_byte_is_signature_invalid() {
    let signer = TestSigner::new("k1");
    let payload = ticket_bytes(|_| {});
    let signature = signer.sign(&payload);
    let ring = signer.ring(&[KeyUsage::Ticket]);
    for position in 0..payload.len() {
        let mut altered = payload.clone();
        altered[position] ^= 0x01;
        let envelope = SignedEnvelope::from_parts(&altered, &signature, signer.key_id.clone());
        assert_eq!(
            envelope.verify(&ring, KeyUsage::Ticket),
            Err(EnvelopeError::Verify(VerifyError::SignatureInvalid)),
            "byte {position} was altered and the envelope still verifies"
        );
    }
    // Appended or removed bytes too (a final line feed is part of the message).
    for altered in [
        [payload.as_slice(), b"\n"].concat(),
        payload[..payload.len() - 1].to_vec(),
    ] {
        let envelope = SignedEnvelope::from_parts(&altered, &signature, signer.key_id.clone());
        let outcome = accept_ticket(&envelope, &ring, &tenant(), &device()).map(|v| v.document);
        assert_eq!(rejection_code(outcome), TicketError::SignatureInvalid);
    }
}

#[test]
fn any_altered_signature_bit_is_signature_invalid() {
    let signer = TestSigner::new("k1");
    let payload = ticket_bytes(|_| {});
    let signature = signer.sign(&payload);
    let ring = signer.ring(&[KeyUsage::Ticket]);
    for bit in 0..512 {
        let mut altered = signature;
        altered[bit / 8] ^= 1 << (bit % 8);
        let envelope = SignedEnvelope::from_parts(&payload, &altered, signer.key_id.clone());
        assert_eq!(
            envelope.verify(&ring, KeyUsage::Ticket),
            Err(EnvelopeError::Verify(VerifyError::SignatureInvalid)),
            "bit {bit} of the signature was flipped and the envelope still verifies"
        );
        assert_eq!(
            verify_detached(&signer.public_key(), &payload, &altered),
            Err(SignatureError::Mismatch),
            "bit {bit}"
        );
    }
    // A signature by another key over the same bytes.
    let other = TestSigner::new("k1");
    let forged = SignedEnvelope::from_parts(&payload, &other.sign(&payload), signer.key_id.clone());
    let outcome = accept_ticket(&forged, &ring, &tenant(), &device()).map(|v| v.document);
    assert_eq!(rejection_code(outcome), TicketError::SignatureInvalid);
}

#[test]
fn unknown_key_id_or_missing_usage_is_unknown_key() {
    let signer = TestSigner::new("tenant-key");
    let payload = ticket_bytes(|_| {});
    let envelope = signer.envelope(&payload);

    // The key is not in the store at all.
    let outcome = accept_ticket(&envelope, &KeyRing::new(), &tenant(), &device());
    assert_eq!(outcome.unwrap_err().code(), Some(TicketError::UnknownKey));
    // The store has the same key under another identifier: no other key is ever tried.
    let renamed = TestSigner {
        key: signer.key.clone(),
        key_id: KeyId::new("other-id").expect("id"),
    };
    let outcome = accept_ticket(
        &envelope,
        &renamed.ring(&[KeyUsage::Ticket]),
        &tenant(),
        &device(),
    );
    assert_eq!(outcome.unwrap_err().code(), Some(TicketError::UnknownKey));
    // The key is there but may only sign bundles and OTA manifests.
    let ring = signer.ring(&[KeyUsage::Bundle, KeyUsage::Ota]);
    let outcome = accept_ticket(&envelope, &ring, &tenant(), &device());
    assert_eq!(outcome.unwrap_err().code(), Some(TicketError::UnknownKey));
    assert_eq!(
        envelope.verify(&ring, KeyUsage::Ticket),
        Err(EnvelopeError::Verify(VerifyError::UnknownKey))
    );
    assert_eq!(
        envelope
            .verify(&ring, KeyUsage::Ota)
            .expect("verifies for its usage"),
        payload
    );

    // Step 1 comes before step 2: an unknown key with a broken signature is still unknown_key.
    let mut broken = signer.sign(&payload);
    broken[0] ^= 0xff;
    let envelope = SignedEnvelope::from_parts(&payload, &broken, KeyId::new("nobody").expect("id"));
    let outcome = accept_ticket(
        &envelope,
        &signer.ring(&[KeyUsage::Ticket]),
        &tenant(),
        &device(),
    );
    assert_eq!(outcome.unwrap_err().code(), Some(TicketError::UnknownKey));
}

#[test]
fn malformed_base64url_makes_the_envelope_itself_invalid() {
    let signer = TestSigner::new("k1");
    // 10 bytes encode to 14 characters: the last one has four spare bits.
    let payload = b"0123456789";
    let good = signer.envelope(payload);
    assert_eq!(good.payload.len(), 14);
    assert_eq!(good.sig.len(), 86);
    let ring = signer.ring(&[KeyUsage::Ticket]);
    assert_eq!(
        good.verify(&ring, KeyUsage::Ticket).expect("verifies"),
        payload
    );

    let standard = |text: &str| text.replace('-', "+").replace('_', "/");
    let non_canonical = |text: &str| {
        // Same decoded bytes for a lenient decoder, different spare bits.
        let (head, last) = text.split_at(text.len() - 1);
        let bumped = match last {
            "9" => "8".to_owned(),
            other => char::from(other.as_bytes()[0] + 1).to_string(),
        };
        format!("{head}{bumped}")
    };
    let mut bad: Vec<(&str, SignedEnvelope)> = Vec::new();
    let with_payload = |text: String| SignedEnvelope {
        payload: text,
        ..good.clone()
    };
    let with_sig = |text: String| SignedEnvelope {
        sig: text,
        ..good.clone()
    };
    bad.push((
        "payload with padding",
        with_payload(format!("{}==", good.payload)),
    ));
    bad.push((
        "payload with a line feed",
        with_payload(format!("{}\n", good.payload)),
    ));
    bad.push((
        "payload with a space",
        with_payload(format!(" {}", good.payload)),
    ));
    bad.push((
        "payload with spare bits",
        with_payload(non_canonical(&good.payload)),
    ));
    bad.push((
        "payload of impossible length",
        with_payload(good.payload[..13].to_owned()),
    ));
    bad.push(("empty payload", with_payload(String::new())));
    bad.push((
        "payload in the standard alphabet",
        with_payload("-_-_".replace('-', "+").replace('_', "/")),
    ));
    bad.push((
        "signature with padding",
        with_sig(format!("{}==", good.sig)),
    ));
    bad.push((
        "signature with a line feed",
        with_sig(format!("{}\n", good.sig)),
    ));
    bad.push((
        "signature of 85 characters",
        with_sig(good.sig[..85].to_owned()),
    ));
    bad.push((
        "signature of 63 bytes",
        with_sig(base64url_encode(&signer.sign(payload)[..63])),
    ));
    bad.push((
        "signature of 65 bytes",
        with_sig(base64url_encode(
            &[signer.sign(payload).as_slice(), &[0]].concat(),
        )),
    ));
    bad.push((
        "signature with spare bits",
        with_sig(non_canonical(&good.sig)),
    ));
    // A signature that uses `-` or `_` somewhere, written in the standard alphabet.
    let mut url_only = good.clone();
    let mut message = payload.to_vec();
    while !url_only.sig.contains(['-', '_']) {
        message.push(b'x');
        url_only = signer.envelope(&message);
    }
    bad.push((
        "signature in the standard alphabet",
        SignedEnvelope {
            sig: standard(&url_only.sig),
            ..url_only.clone()
        },
    ));

    for (what, envelope) in &bad {
        assert!(
            envelope.validate().is_err(),
            "{what}: the envelope validates"
        );
        assert!(
            matches!(
                envelope.verify(&ring, KeyUsage::Ticket),
                Err(EnvelopeError::Malformed(_))
            ),
            "{what}: not reported as a malformed envelope"
        );
        // Step 0 precedes step 1: malformed even when the key is unknown.
        assert!(
            matches!(
                envelope.verify(&KeyRing::new(), KeyUsage::Ticket),
                Err(EnvelopeError::Malformed(_))
            ),
            "{what}: an unknown key hid the malformed envelope"
        );
        // There is no per-ticket code: the message that carries the envelope is invalid.
        let rejection = accept_ticket(envelope, &ring, &tenant(), &device()).unwrap_err();
        assert!(
            matches!(rejection, TicketRejection::MalformedEnvelope(_)),
            "{what}: {rejection}"
        );
        assert_eq!(rejection.code(), None, "{what}");
        let wire = serde_json::to_vec(envelope).expect("envelope JSON");
        assert!(
            decode::<SignedEnvelope>(&wire).is_err(),
            "{what}: decode accepts the envelope"
        );
    }
}

#[test]
fn payload_checks_run_after_the_signature_and_in_step_order() {
    let signer = TestSigner::new("k1");
    let code = |payload: &[u8]| rejection_code(accept(&signer, payload));

    // Step 3: UTF-8 without BOM, strict JSON, an object.
    assert_eq!(code(b"not json"), TicketError::PayloadInvalid);
    assert_eq!(code(b"[1]"), TicketError::PayloadInvalid);
    assert_eq!(code(&[0xff, b'{', b'}']), TicketError::PayloadInvalid);
    assert_eq!(
        code(&[b"\xef\xbb\xbf".as_slice(), &ticket_bytes(|_| {})].concat()),
        TicketError::PayloadInvalid
    );
    let good = String::from_utf8(ticket_bytes(|_| {})).expect("utf-8");
    let duplicated = good.replacen(
        "\"case_version\":3",
        "\"case_version\":9,\"case_version\":3",
        1,
    );
    assert_ne!(duplicated, good);
    assert_eq!(code(duplicated.as_bytes()), TicketError::PayloadInvalid);
    // Step 4: an unknown format is reported as such and the rest is not interpreted.
    assert_eq!(
        code(br#"{"ticket_format":2,"anything":"else"}"#),
        TicketError::UnsupportedFormat
    );
    assert_eq!(
        code(&ticket_bytes(|t| t["ticket_format"] = json!(2))),
        TicketError::UnsupportedFormat
    );
    assert_eq!(
        code(&ticket_bytes(|t| t["ticket_format"] = json!("1"))),
        TicketError::UnsupportedFormat
    );
    // The format is read by value, as the `const` of the schema: `1.0` is format 1, and any
    // other number is an unknown format, whole or not.
    let as_float = ticket_bytes(|t| t["ticket_format"] = json!(1.0));
    assert!(String::from_utf8_lossy(&as_float).contains("\"ticket_format\":1.0"));
    assert!(accept(&signer, &as_float).is_ok());
    for other in [json!(2.0), json!(1.5), json!(0), json!(-1), json!(1e300)] {
        assert_eq!(
            code(&ticket_bytes(|t| t["ticket_format"] = other.clone())),
            TicketError::UnsupportedFormat,
            "ticket_format {other}"
        );
    }
    assert_eq!(code(br#"{"ota_format":1}"#), TicketError::UnsupportedFormat);
    // Step 5: the document follows its contract; signed documents are closed.
    assert_eq!(
        code(&ticket_bytes(|t| t["extra"] = json!(true))),
        TicketError::PayloadInvalid
    );
    assert_eq!(
        code(&ticket_bytes(|t| {
            t.as_object_mut().expect("object").remove("scope_note");
        })),
        TicketError::PayloadInvalid
    );
    assert_eq!(
        code(&ticket_bytes(|t| t["authorized_users"] = json!([]))),
        TicketError::PayloadInvalid
    );
    assert_eq!(
        code(&ticket_bytes(|t| t["case_version"] = json!(0))),
        TicketError::PayloadInvalid
    );
    assert_eq!(
        code(&ticket_bytes(
            |t| t["authorized_users"][0]["role"] = json!("device")
        )),
        TicketError::PayloadInvalid
    );
    assert_eq!(
        code(&ticket_bytes(
            |t| t["authorized_users"][0]["user_id"] = json!("someone@example.invalid")
        )),
        TicketError::PayloadInvalid
    );
    // The right values under the wrong JSON type: serde alone reads a user written as the
    // array of its members; the contract says it is an object.
    assert_eq!(
        code(&ticket_bytes(
            |t| t["authorized_users"][0] = json!(["user-0001", "surgeon"])
        )),
        TicketError::PayloadInvalid
    );
    assert!(
        serde_json::from_slice::<RehearsalTicket>(&ticket_bytes(|t| {
            t["authorized_users"][0] = json!(["user-0001", "surgeon"]);
        }))
        .is_ok()
    );
    // A date with the right shape that does not exist in the calendar.
    assert_eq!(
        code(&ticket_bytes(
            |t| t["not_after"] = json!("2026-02-30T08:00:00Z")
        )),
        TicketError::PayloadInvalid
    );
    assert_eq!(
        code(&ticket_bytes(
            |t| t["not_before"] = json!("2026-01-15T08:00:00+01:00")
        )),
        TicketError::PayloadInvalid
    );

    // Nothing of the payload is looked at before the signature: a well-signed unknown format
    // is `unsupported_format`, the same bytes with a broken signature are `signature_invalid`.
    let payload = ticket_bytes(|t| t["ticket_format"] = json!(2));
    let mut signature = signer.sign(&payload);
    signature[10] ^= 0x04;
    let envelope = SignedEnvelope::from_parts(&payload, &signature, signer.key_id.clone());
    let error =
        open_signed::<RehearsalTicket>(&envelope, &signer.ring(&[KeyUsage::Ticket])).unwrap_err();
    assert_eq!(error.code(), Some(SignedDocCode::SignatureInvalid));
}

#[test]
fn detached_signatures_with_a_generated_key() {
    let signer = TestSigner::new("bundle-key");
    let manifest = b"{\"bundle_format\":1}\n";
    let signature = signer.sign(manifest);
    assert_eq!(
        verify_detached(&signer.public_key(), manifest, &signature),
        Ok(())
    );
    assert_eq!(
        verify_detached(&signer.public_key(), b"{\"bundle_format\":2}\n", &signature),
        Err(SignatureError::Mismatch)
    );
    let other = TestSigner::new("bundle-key");
    assert_eq!(
        verify_detached(&other.public_key(), manifest, &signature),
        Err(SignatureError::Mismatch)
    );
    assert_eq!(
        verify_detached(&signer.public_key(), manifest, &signature[..32]),
        Err(SignatureError::InvalidSignatureLength)
    );
    assert_eq!(
        verify_detached(
            &signer.public_key(),
            manifest,
            &[signature.as_slice(), &[0]].concat()
        ),
        Err(SignatureError::InvalidSignatureLength)
    );
}

// ---------------------------------------------------------------------------------------------
// Rehearsal ticket
// ---------------------------------------------------------------------------------------------

#[test]
fn ticket_for_another_tenant_or_device_is_rejected_at_acceptance() {
    let signer = TestSigner::new("k1");
    let code =
        |edit: &dyn Fn(&mut Value)| rejection_code(accept(&signer, &ticket_bytes(|t| edit(t))));
    assert_eq!(
        code(&|t| t["device_id"] = json!("table-0002")),
        TicketError::WrongDevice
    );
    assert_eq!(
        code(&|t| t["tenant_id"] = json!("other-tenant")),
        TicketError::WrongTenant
    );
    // Identifiers are compared exactly.
    assert_eq!(
        code(&|t| t["device_id"] = json!("TABLE-0001")),
        TicketError::WrongDevice
    );
    // Contract order: tenant, then device, then the rules the schema cannot express.
    assert_eq!(
        code(&|t| {
            t["tenant_id"] = json!("other-tenant");
            t["device_id"] = json!("table-0002");
            t["not_after"] = t["not_before"].clone();
        }),
        TicketError::WrongTenant
    );
    assert_eq!(
        code(&|t| {
            t["device_id"] = json!("table-0002");
            t["not_after"] = t["not_before"].clone();
        }),
        TicketError::WrongDevice
    );
    // A window that is empty or reversed, compared as instants.
    assert_eq!(
        code(&|t| t["not_after"] = t["not_before"].clone()),
        TicketError::PayloadInvalid
    );
    assert_eq!(
        code(&|t| t["not_after"] = json!("2026-01-15T08:00:00.000Z")),
        TicketError::PayloadInvalid
    );
    assert_eq!(
        code(&|t| t["not_after"] = json!("2026-01-15T07:59:59.999999Z")),
        TicketError::PayloadInvalid
    );
    // A repeated user.
    assert_eq!(
        code(&|t| t["authorized_users"][1]["user_id"] = json!("user-0001")),
        TicketError::PayloadInvalid
    );
    // Acceptance does not look at the clock, the case or the user: an old ticket is accepted
    // and simply never grants a permit.
    let old = accept(
        &signer,
        &ticket_bytes(|t| {
            t["not_before"] = json!("2001-01-01T00:00:00Z");
            t["not_after"] = json!("2001-01-02T00:00:00Z");
        }),
    )
    .expect("an expired ticket is still accepted");
    assert_eq!(
        old.check_validity(&ts("2026-01-15T09:00:00Z")),
        Err(TicketDenial::Expired)
    );
}

#[test]
fn ticket_validity_window_with_an_injected_clock() {
    let signer = TestSigner::new("k1");
    let ticket = accept(&signer, &ticket_bytes(|_| {})).expect("accepted");
    let case = loaded_case();
    let clock = ManualWallClock::new(&ts("2026-01-15T07:59:59.999999Z"));
    let permit = |clock: &ManualWallClock| ticket.check_for_session(&case, &clock.now_utc());

    assert_eq!(
        permit(&clock),
        Err(TicketDenial::NotYetValid),
        "one microsecond early"
    );
    clock.advance(Duration::from_micros(1));
    assert_eq!(clock.now_utc(), ticket.not_before);
    assert_eq!(permit(&clock), Ok(()), "not_before is included");
    clock.advance(Duration::from_secs(12 * 3600));
    assert_eq!(permit(&clock), Ok(()), "inside the window");
    clock.set(&ts("2026-01-16T07:59:59.999999Z"));
    assert_eq!(permit(&clock), Ok(()), "one microsecond before the end");
    clock.advance(Duration::from_micros(1));
    assert_eq!(clock.now_utc(), ticket.not_after);
    assert_eq!(
        permit(&clock),
        Err(TicketDenial::Expired),
        "not_after is excluded"
    );
    clock.advance(Duration::from_secs(365 * 24 * 3600));
    assert_eq!(permit(&clock), Err(TicketDenial::Expired));
    // A wall clock may go back.
    clock.set(&ts("2020-06-01T00:00:00Z"));
    assert_eq!(permit(&clock), Err(TicketDenial::NotYetValid));

    // Instants, not text: the same instant written with another number of fractional digits.
    assert_eq!(
        ticket.check_validity(&ts("2026-01-15T08:00:00.000000000Z")),
        Ok(())
    );
    assert_eq!(
        ticket.check_validity(&ts("2026-01-16T08:00:00.000Z")),
        Err(TicketDenial::Expired)
    );
    // "2026-01-15T08:00:00.5Z" sorts after "2026-01-15T08:00:00Z" as an instant although the
    // text comparison of the two would say the opposite ('.' < 'Z').
    let fractional = accept(
        &signer,
        &ticket_bytes(|t| t["not_before"] = json!("2026-01-15T08:00:00.5Z")),
    )
    .expect("accepted");
    assert_eq!(
        fractional.check_validity(&ts("2026-01-15T08:00:00Z")),
        Err(TicketDenial::NotYetValid)
    );
    assert_eq!(
        fractional.check_validity(&ts("2026-01-15T08:00:00.500Z")),
        Ok(())
    );
}

#[test]
fn ticket_for_another_case_version_or_manifest_grants_nothing() {
    let signer = TestSigner::new("k1");
    let ticket = accept(&signer, &ticket_bytes(|_| {})).expect("accepted");
    let inside = ts("2026-01-15T12:00:00Z");
    let case = loaded_case();
    assert_eq!(ticket.check_for_session(&case, &inside), Ok(()));

    let other_id = CaseRef {
        case_id: CaseId::parse("11111111-2222-4333-8444-555555555555").expect("case id"),
        ..case
    };
    let other_version = CaseRef {
        case_version: 4,
        ..case
    };
    let other_manifest = CaseRef {
        manifest_sha256: Sha256Hex::of(b"another manifest"),
        ..case
    };
    for other in [other_id, other_version, other_manifest] {
        assert_eq!(
            ticket.check_for_session(&other, &inside),
            Err(TicketDenial::WrongCase)
        );
        // The case is checked before the clock.
        assert_eq!(
            ticket.check_for_session(&other, &ts("2030-01-01T00:00:00Z")),
            Err(TicketDenial::WrongCase)
        );
    }
    assert!(ticket.authorizes_user(&UserId::new("user-0002").expect("user id")));
    assert!(!ticket.authorizes_user(&UserId::new("user-0003").expect("user id")));
}

#[test]
fn session_permit_selection_follows_the_contract() {
    let signer = TestSigner::new("k1");
    let make = |id: &str, not_after: &str| {
        accept(
            &signer,
            &ticket_bytes(|t| {
                t["ticket_id"] = json!(id);
                t["not_after"] = json!(not_after);
            }),
        )
        .expect("accepted")
    };
    let short = make(
        "aaaaaaaa-0000-4000-8000-000000000001",
        "2026-01-15T20:00:00Z",
    );
    let long_b = make(
        "bbbbbbbb-0000-4000-8000-000000000002",
        "2026-01-16T08:00:00Z",
    );
    let long_a = make(
        "aaaaaaaa-0000-4000-8000-000000000003",
        "2026-01-16T08:00:00.000Z",
    );
    let other_case = accept(
        &signer,
        &ticket_bytes(|t| {
            t["ticket_id"] = json!("cccccccc-0000-4000-8000-000000000004");
            t["case_version"] = json!(4);
            t["not_after"] = json!("2026-02-01T00:00:00Z");
        }),
    )
    .expect("accepted");
    let all = [&short, &long_b, &long_a, &other_case];
    let case = loaded_case();
    let now = ts("2026-01-15T12:00:00Z");
    let id = |t: &RehearsalTicket| t.ticket_id;
    let select =
        |now: &Timestamp, revoked: &[TicketId], withdrawn: &[(CaseId, u32)], reliable: bool| {
            select_session_ticket(
                all.iter().copied(),
                &case,
                now,
                revoked,
                withdrawn,
                reliable,
            )
            .map(id)
        };

    // Latest not_after wins; on a tie (same instant, different text) the smallest ticket_id.
    assert_eq!(select(&now, &[], &[], true), Some(long_a.ticket_id));
    assert_eq!(
        select(&now, &[long_a.ticket_id], &[], true),
        Some(long_b.ticket_id)
    );
    assert_eq!(
        select(&now, &[long_a.ticket_id, long_b.ticket_id], &[], true),
        Some(short.ticket_id)
    );
    // After the short one expires only the long ones qualify; after all expire, none.
    assert_eq!(
        select(
            &ts("2026-01-15T20:00:00Z"),
            &[long_a.ticket_id, long_b.ticket_id],
            &[],
            true
        ),
        None
    );
    assert_eq!(select(&ts("2026-01-16T08:00:00Z"), &[], &[], true), None);
    assert_eq!(select(&ts("2026-01-15T07:00:00Z"), &[], &[], true), None);
    // A withdrawn case version or an unreliable clock: no ticket authorizes.
    assert_eq!(
        select(&now, &[], &[(case.case_id, case.case_version)], true),
        None
    );
    assert_eq!(
        select(&now, &[], &[(case.case_id, 4)], true),
        Some(long_a.ticket_id)
    );
    assert_eq!(select(&now, &[], &[], false), None);
    // A ticket for another version never serves this one.
    let only_other = [&other_case];
    assert_eq!(
        select_session_ticket(only_other.iter().copied(), &case, &now, &[], &[], true).map(id),
        None
    );
}

// ---------------------------------------------------------------------------------------------
// OTA manifest
// ---------------------------------------------------------------------------------------------

fn ota_value() -> Value {
    json!({
        "ota_format": 1,
        "release_id": "c2d1b7a0-9f3e-4b7c-8a55-3e1f0d9c8b7a",
        "component": "starkpel-edge",
        "channel": "beta",
        "version": "0.2.0",
        "target": "x86_64-unknown-linux-gnu",
        "artifacts": [{
            "name": "starkpel-edge-0.2.0.bin",
            "url": "https://updates.example.invalid/starkpel-edge-0.2.0.bin",
            "size_bytes": 1_048_576,
            "sha256": MANIFEST_SHA256,
        }],
        "min_current_version": "0.1.0",
        "allow_downgrade": false,
        "issued_at": "2026-01-10T12:00:00Z",
        "not_after": "2026-04-10T12:00:00Z",
    })
}

#[test]
fn ota_manifest_signature_usage_and_context_checks() {
    let signer = TestSigner::new("platform-ota");
    let open = |edit: &dyn Fn(&mut Value)| {
        let mut value = ota_value();
        edit(&mut value);
        let payload = serde_json::to_vec(&value).expect("manifest JSON");
        open_signed::<OtaManifest>(&signer.envelope(&payload), &signer.ring(&[KeyUsage::Ota]))
    };
    let manifest = open(&|_| {}).expect("verifies").document;

    // A ticket key cannot sign an OTA manifest.
    let payload = serde_json::to_vec(&ota_value()).expect("manifest JSON");
    let error = open_signed::<OtaManifest>(
        &signer.envelope(&payload),
        &signer.ring(&[KeyUsage::Ticket]),
    )
    .unwrap_err();
    assert_eq!(error.code(), Some(SignedDocCode::UnknownKey));
    assert_eq!(
        open(&|m| m["ota_format"] = json!(2)).unwrap_err().code(),
        Some(SignedDocCode::UnsupportedFormat)
    );
    for edit in [
        (&|m: &mut Value| m["artifacts"] = json!([])) as &dyn Fn(&mut Value),
        &|m| m["version"] = json!("0.2"),
        &|m| m["component"] = json!("other-component"),
        &|m| m["artifacts"][0]["url"] = json!("ftp://updates.example.invalid/x.bin"),
        &|m| m["artifacts"][0]["size_bytes"] = json!(0),
        &|m| m["not_after"] = json!("2026-02-30T12:00:00Z"),
        &|m| m["extra"] = json!(1),
    ] {
        assert_eq!(
            open(edit).unwrap_err().code(),
            Some(SignedDocCode::PayloadInvalid)
        );
    }

    let target = TargetTriple::new("x86_64-unknown-linux-gnu").expect("target");
    let installed = Semver::parse("0.1.3").expect("semver");
    let clock = ManualWallClock::new(&ts("2026-02-01T00:00:00Z"));
    let now = clock.now_utc();
    let context = OtaContext {
        now: &now,
        component: OtaComponent::StarkpelEdge,
        target: &target,
        installed_version: &installed,
        allow_http: false,
    };
    assert_eq!(manifest.check_applicable(&context), Ok(()));

    // Expiry: `now < not_after`, the limit excluded.
    let just_before = ts("2026-04-10T11:59:59.999Z");
    assert_eq!(
        manifest.check_applicable(&OtaContext {
            now: &just_before,
            ..context.clone()
        }),
        Ok(())
    );
    let at_limit = ts("2026-04-10T12:00:00Z");
    assert!(manifest.is_expired_at(&at_limit));
    assert_eq!(
        manifest.check_applicable(&OtaContext {
            now: &at_limit,
            ..context.clone()
        }),
        Err(OtaRejection::ManifestExpired)
    );
    // Target.
    let arm = TargetTriple::new("aarch64-unknown-linux-gnu").expect("target");
    assert_eq!(
        manifest.check_applicable(&OtaContext {
            target: &arm,
            ..context.clone()
        }),
        Err(OtaRejection::WrongTarget)
    );
    // Versions, by Semantic Versioning precedence (build metadata does not count).
    for (installed, expected) in [
        ("0.2.0", Err(OtaRejection::DowngradeNotAllowed)),
        ("0.2.0+build.7", Err(OtaRejection::DowngradeNotAllowed)),
        ("0.3.0", Err(OtaRejection::DowngradeNotAllowed)),
        ("0.2.0-rc.1", Ok(())),
        ("0.1.0", Ok(())),
        ("0.0.9", Err(OtaRejection::VersionTooOld)),
        ("0.1.0-alpha", Err(OtaRejection::VersionTooOld)),
    ] {
        let installed_version = Semver::parse(installed).expect("semver");
        assert_eq!(
            manifest.check_applicable(&OtaContext {
                installed_version: &installed_version,
                ..context.clone()
            }),
            expected,
            "installed {installed}"
        );
    }
    let downgrade = open(&|m| {
        m["allow_downgrade"] = json!(true);
        m["min_current_version"] = json!(null);
    })
    .expect("verifies")
    .document;
    let newer = Semver::parse("9.0.0").expect("semver");
    assert_eq!(
        downgrade.check_applicable(&OtaContext {
            installed_version: &newer,
            ..context.clone()
        }),
        Ok(())
    );

    // Transport: http only with the local development setting; repeated names never.
    let plain = open(&|m| m["artifacts"][0]["url"] = json!("http://127.0.0.1:8080/x.bin"))
        .expect("verifies")
        .document;
    assert_eq!(
        plain.check_applicable(&context),
        Err(OtaRejection::PayloadInvalid)
    );
    assert_eq!(
        plain.check_applicable(&OtaContext {
            allow_http: true,
            ..context.clone()
        }),
        Ok(())
    );
    let repeated = open(&|m| {
        let artifact = m["artifacts"][0].clone();
        m["artifacts"].as_array_mut().expect("array").push(artifact);
    })
    .expect("verifies")
    .document;
    assert_eq!(
        repeated.check_applicable(&context),
        Err(OtaRejection::PayloadInvalid)
    );
    // The name alone must be unique: two different files under one name, wherever the
    // repetition is in the list, and with a third artifact between them.
    for (first, second) in [(0usize, 1usize), (0, 2), (1, 2)] {
        let same_name = open(&|m| {
            let artifacts = m["artifacts"].as_array_mut().expect("array");
            let base = artifacts[0].clone();
            artifacts.clear();
            for (index, file) in ["a.bin", "b.bin", "c.bin"].into_iter().enumerate() {
                let mut artifact = base.clone();
                artifact["name"] = json!(file);
                artifact["url"] = json!(format!("https://updates.example.invalid/{index}/{file}"));
                artifact["size_bytes"] = json!(1000 + index);
                artifact["sha256"] = json!(format!("{index}").repeat(64));
                artifacts.push(artifact);
            }
            let name = artifacts[first]["name"].clone();
            artifacts[second]["name"] = name;
        })
        .expect("verifies: the schema does not express the uniqueness of names")
        .document;
        assert_eq!(same_name.artifacts.len(), 3);
        assert_ne!(
            same_name.artifacts[first].url,
            same_name.artifacts[second].url
        );
        assert_eq!(
            same_name.check_applicable(&context),
            Err(OtaRejection::PayloadInvalid),
            "artifacts {first} and {second} share a name"
        );
    }
    // Three different names are fine.
    let distinct = open(&|m| {
        let artifacts = m["artifacts"].as_array_mut().expect("array");
        for file in ["b.bin", "c.bin"] {
            let mut artifact = artifacts[0].clone();
            artifact["name"] = json!(file);
            artifacts.push(artifact);
        }
    })
    .expect("verifies")
    .document;
    assert_eq!(distinct.check_applicable(&context), Ok(()));
    // The first failing check gives the code: a plain-http manifest for another target.
    assert_eq!(
        plain.check_applicable(&OtaContext {
            target: &arm,
            ..context.clone()
        }),
        Err(OtaRejection::PayloadInvalid)
    );
    assert_eq!(
        manifest.check_applicable(&OtaContext {
            target: &arm,
            now: &at_limit,
            ..context
        }),
        Err(OtaRejection::WrongTarget)
    );
}
