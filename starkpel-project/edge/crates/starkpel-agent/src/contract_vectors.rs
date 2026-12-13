//! The agent's verifiers against the contract test vectors (`contracts/vectors/`): the
//! signed-envelope vectors through the ticket store and the OTA admission, and the small-order
//! keys through the trust store. The vectors are read from the contracts at test time, so a
//! regenerated vector file is picked up as is.

use serde_json::Value;
use starkpel_core::common::CaseRef;
use starkpel_core::crypto::{
    KeyUsage, OtaComponent, OtaContext, Sha256Hex, SignedEnvelope, TicketError,
};
use starkpel_core::ids::{CaseId, DeviceId, KeyId, Semver, TargetTriple, TenantId, UserId};
use starkpel_core::mqtt::TicketVerdict;
use starkpel_core::time::Timestamp;

use crate::clock::ClockStatus;
use crate::config::{TrustStore, TrustedKey};
use crate::ota::OtaMachine;
use crate::persist::test_dir::TestDir;
use crate::tickets::{SessionDenial, TicketBook};

const VECTORS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../contracts/vectors/");

fn vector(name: &str) -> Value {
    let path = format!("{VECTORS}{name}");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_slice(&bytes).unwrap()
}

fn store(key_id: &str, public_key_hex: &str, usages: &[KeyUsage]) -> TrustStore {
    TrustStore {
        keys: vec![TrustedKey {
            key_id: KeyId::new(key_id).unwrap(),
            public_key_hex: public_key_hex.to_owned(),
            usages: usages.to_vec(),
        }],
    }
}

fn envelope(value: &Value) -> SignedEnvelope {
    serde_json::from_value(value.clone()).unwrap()
}

fn document<'a>(vectors: &'a Value, name: &str) -> &'a Value {
    vectors["documents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == name)
        .unwrap_or_else(|| panic!("no document `{name}` in the vectors"))
}

/// The tenant, device and case of the vector ticket (its payload, read as JSON).
fn ticket_book_for(doc: &Value) -> (TicketBook, CaseRef, Value) {
    let payload: Value = serde_json::from_str(doc["payload_utf8"].as_str().unwrap()).unwrap();
    let book = TicketBook::new(
        TenantId::new(payload["tenant_id"].as_str().unwrap()).unwrap(),
        DeviceId::new(payload["device_id"].as_str().unwrap()).unwrap(),
    );
    let case = CaseRef {
        case_id: CaseId::parse(payload["case_id"].as_str().unwrap()).unwrap(),
        case_version: u32::try_from(payload["case_version"].as_u64().unwrap()).unwrap(),
        manifest_sha256: Sha256Hex::parse(payload["manifest_sha256"].as_str().unwrap()).unwrap(),
    };
    (book, case, payload)
}

fn ticket_verdict(book: &TicketBook, env: &SignedEnvelope, trust: &TrustStore) -> TicketBook {
    let ring = trust.ring().unwrap();
    let (prepared, _) = book
        .prepare(std::slice::from_ref(env), &[], &[], &ring)
        .unwrap();
    prepared
}

#[test]
fn vector_ticket_is_accepted_and_authorizes_its_users() {
    let vectors = vector("signed-envelope.json");
    let doc = document(&vectors, "rehearsal_ticket");
    let (book, case, payload) = ticket_book_for(doc);
    let trust = store(
        vectors["key_id"].as_str().unwrap(),
        vectors["public_key_hex"].as_str().unwrap(),
        &[KeyUsage::Ticket],
    );
    let mut book2 = book.clone();
    book2.commit(ticket_verdict(&book, &envelope(&doc["envelope"]), &trust));
    let statuses = book2.statuses();
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses[0].status, TicketVerdict::Accepted, "{statuses:?}");
    assert_eq!(
        statuses[0].payload_sha256,
        Sha256Hex::parse(doc["payload_sha256"].as_str().unwrap()).unwrap()
    );
    // Inside the window, with a reliable clock: every listed user may start a session.
    let not_before = Timestamp::parse(payload["not_before"].as_str().unwrap()).unwrap();
    let not_after = Timestamp::parse(payload["not_after"].as_str().unwrap()).unwrap();
    let inside = Timestamp::parse("2026-01-15T10:00:00Z").unwrap();
    assert!(not_before <= inside && inside < not_after);
    for user in payload["authorized_users"].as_array().unwrap() {
        let user = UserId::new(user["user_id"].as_str().unwrap()).unwrap();
        let permit = book2
            .authorize_session(&case, &user, &inside, ClockStatus::Reliable)
            .unwrap();
        assert_eq!(permit.case, case);
    }
    // At `not_after` (exclusive) it no longer does.
    assert!(matches!(
        book2.permit(&case, &not_after, ClockStatus::Reliable),
        Err(SessionDenial::Expired)
    ));
}

#[test]
fn vector_must_fail_envelopes_are_rejected_as_signature_invalid() {
    let vectors = vector("signed-envelope.json");
    let (book, _, _) = ticket_book_for(document(&vectors, "rehearsal_ticket"));
    let cases = vectors["must_fail"].as_array().unwrap();
    assert!(cases.len() >= 4);
    for case in cases {
        let trust = store(
            vectors["key_id"].as_str().unwrap(),
            case["public_key_hex"].as_str().unwrap(),
            &[KeyUsage::Ticket],
        );
        let prepared = ticket_verdict(&book, &envelope(&case["envelope"]), &trust);
        let status = prepared.statuses()[0];
        assert_eq!(status.status, TicketVerdict::Rejected, "{}", case["name"]);
        assert_eq!(
            status.error,
            Some(TicketError::SignatureInvalid),
            "{}",
            case["name"]
        );
    }
}

#[test]
fn vector_key_without_the_required_usage_is_an_unknown_key() {
    let vectors = vector("signed-envelope.json");
    let doc = document(&vectors, "rehearsal_ticket");
    let (book, _, _) = ticket_book_for(doc);
    let trust = store(
        vectors["key_id"].as_str().unwrap(),
        vectors["public_key_hex"].as_str().unwrap(),
        &[KeyUsage::Bundle, KeyUsage::Ota],
    );
    let prepared = ticket_verdict(&book, &envelope(&doc["envelope"]), &trust);
    assert_eq!(prepared.statuses()[0].error, Some(TicketError::UnknownKey));
}

#[test]
fn vector_ota_manifest_is_admitted_only_with_an_ota_key() {
    let vectors = vector("signed-envelope.json");
    let doc = document(&vectors, "ota_manifest");
    let payload: Value = serde_json::from_str(doc["payload_utf8"].as_str().unwrap()).unwrap();
    let env = envelope(&doc["envelope"]);
    let key_id = vectors["key_id"].as_str().unwrap();
    let key = vectors["public_key_hex"].as_str().unwrap();
    let now = Timestamp::parse("2026-02-01T00:00:00Z").unwrap();
    let target = TargetTriple::new(payload["target"].as_str().unwrap()).unwrap();
    let installed = Semver::parse(payload["min_current_version"].as_str().unwrap()).unwrap();
    let ctx = OtaContext {
        now: &now,
        component: OtaComponent::StarkpelEdge,
        target: &target,
        installed_version: &installed,
        allow_http: false,
    };
    let dir = TestDir::new("vectors-ota");
    let machine = OtaMachine::open(&dir.path().join("ota")).unwrap();

    let ota = store(key_id, key, &[KeyUsage::Ota]).ring().unwrap();
    let verified = machine.admit(&env, &ota, &ctx, false).unwrap();
    assert_eq!(
        verified.document.version.to_string(),
        payload["version"].as_str().unwrap()
    );

    let ticket_only = store(key_id, key, &[KeyUsage::Ticket]).ring().unwrap();
    let rejected = machine.admit(&env, &ticket_only, &ctx, false).unwrap_err();
    assert_eq!(rejected.code, "unknown_key");

    // A ticket envelope is not an OTA manifest, whatever key signed it.
    let ticket = envelope(&document(&vectors, "rehearsal_ticket")["envelope"]);
    let both = store(key_id, key, &[KeyUsage::Ota, KeyUsage::Ticket])
        .ring()
        .unwrap();
    assert!(machine.admit(&ticket, &both, &ctx, false).is_err());
}

#[test]
fn vector_small_order_and_off_curve_keys_are_refused_by_the_trust_store() {
    let vectors = vector("ed25519-small-order-keys.json");
    let reject: Vec<&Value> = vectors["must_reject"]
        .as_array()
        .unwrap()
        .iter()
        .chain(vectors["must_reject_not_on_curve"].as_array().unwrap())
        .collect();
    assert!(reject.len() >= 9);
    for key in reject {
        let hex = key["public_key_hex"].as_str().unwrap();
        assert!(
            store("degenerate", hex, &[KeyUsage::Ticket])
                .ring()
                .is_err(),
            "{} accepted",
            key["name"]
        );
    }
    for key in vectors["must_accept"].as_array().unwrap() {
        let hex = key["public_key_hex"].as_str().unwrap();
        assert!(
            store("fine", hex, &[KeyUsage::Ticket]).ring().is_ok(),
            "{} refused",
            key["name"]
        );
    }
}
