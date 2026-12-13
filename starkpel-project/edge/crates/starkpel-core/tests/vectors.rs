//! The contract vectors of `contracts/vectors/` that this crate implements, checked value by
//! value: `ws-binary-frames.json`, `session-log-chain.*`, `state-hash.json`,
//! `signed-envelope.json`, `ed25519-small-order-keys.json` and `hand-poses.json`.
//!
//! A vector file that is missing or lacks a member fails the test with a message that names
//! it (see `common/mod.rs`); nothing is skipped.

mod common;

use common::{hex_bytes, list, member, read_contract, read_contract_json, text, uint};
use glam::Vec3;
use serde_json::Value;
use starkpel_core::crypto::{
    base64url_decode, open_signed, sha256_hex, verify_detached, EnvelopeError, KeyRing,
    KeyRingError, KeyUsage, OtaManifest, RehearsalTicket, Sha256Hex, SignatureError,
    SignedEnvelope, VerifyError,
};
use starkpel_core::decode;
use starkpel_core::hand::{Finger, HandJoint, Handedness, JOINT_COUNT};
use starkpel_core::ids::KeyId;
use starkpel_core::session_log::{
    parse_record, split_lines, state_sha256, verify_chain, verify_log_bytes, ChainVerifier,
    ChainWriter, RecordKind, VerifyReport, GENESIS_PREV,
};
use starkpel_core::synth_hand::{self, PoseKind, SynthHand, HAND_POSES_JSON};
use starkpel_core::ws::binary::{
    self, BinaryFrame, BinaryFrameError, Decoded, FrameHeader, CHECK_ORDER, HEADER_LEN,
};

// ---------------------------------------------------------------------------------------------
// ws-binary-frames.json
// ---------------------------------------------------------------------------------------------

const WS_VECTOR: &str = "vectors/ws-binary-frames.json";

fn f32_triples(value: &Value, context: &str) -> Vec<[f32; 3]> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("{context}: not an array"))
        .iter()
        .map(|triple| {
            let triple = triple.as_array().filter(|t| t.len() == 3);
            let triple = triple.unwrap_or_else(|| panic!("{context}: not a list of triples"));
            let mut out = [0f32; 3];
            for (dst, src) in out.iter_mut().zip(triple) {
                // Decimal to binary32, round to nearest even: what the vector note prescribes.
                *dst = src
                    .as_f64()
                    .unwrap_or_else(|| panic!("{context}: not a number"))
                    as f32;
            }
            out
        })
        .collect()
}

#[test]
fn ws_binary_header_layout_and_check_order_match_the_vector() {
    let vector = read_contract_json(WS_VECTOR);
    let order: Vec<&str> = list(&vector, "check_order", WS_VECTOR)
        .iter()
        .map(|v| v.as_str().expect("check_order holds strings"))
        .collect();
    assert_eq!(order, CHECK_ORDER);

    // The layout table of the vector against the bytes the crate writes.
    let header = FrameHeader {
        msg_type: 0x0201,
        flags: 0x0403,
        tick: 0x0c0b_0a09_0807_0605,
        count: 0x100f_0e0d,
        version: 0x1413_1211,
    };
    let bytes = header.to_bytes();
    let mut expected_offset = 0;
    for field in list(&vector, "header_layout", WS_VECTOR) {
        let name = text(field, "field", WS_VECTOR);
        let offset = uint(field, "offset", WS_VECTOR) as usize;
        let size = uint(field, "size", WS_VECTOR) as usize;
        assert_eq!(offset, expected_offset, "field `{name}` is not contiguous");
        expected_offset += size;
        let slice = &bytes[offset..offset + size];
        match name {
            "magic" => assert_eq!(slice, text(field, "value", WS_VECTOR).as_bytes()),
            // Little-endian: the bytes of each field count upwards from its lowest byte.
            "msg_type" => assert_eq!(slice, [1, 2]),
            "flags" => assert_eq!(slice, [3, 4]),
            "tick" => assert_eq!(slice, [5, 6, 7, 8, 9, 10, 11, 12]),
            "count" => assert_eq!(slice, [13, 14, 15, 16]),
            "version" => assert_eq!(slice, [17, 18, 19, 20]),
            other => {
                panic!("the vector describes a header field this crate does not know: {other}")
            }
        }
    }
    assert_eq!(expected_offset, HEADER_LEN);
}

#[test]
fn ws_binary_valid_frames_decode_and_encode_to_the_same_bytes() {
    let vector = read_contract_json(WS_VECTOR);
    let cases = list(&vector, "valid", WS_VECTOR);
    assert!(
        cases.len() >= 7,
        "the vector has {} valid frames",
        cases.len()
    );
    for case in cases {
        let name = text(case, "name", WS_VECTOR);
        let frame = hex_bytes(case, "frame_hex", name);
        assert_eq!(
            frame.len() as u64,
            uint(case, "frame_length", name),
            "{name}"
        );
        let header_hex = hex_bytes(case, "header_hex", name);
        let payload_hex = hex_bytes(case, "payload_hex", name);
        assert_eq!([header_hex.clone(), payload_hex].concat(), frame, "{name}");

        let header = FrameHeader::parse(&frame).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            u64::from(header.msg_type),
            uint(case, "msg_type", name),
            "{name}"
        );
        assert_eq!(u64::from(header.flags), uint(case, "flags", name), "{name}");
        assert_eq!(header.tick, uint(case, "tick", name), "{name}");
        assert_eq!(u64::from(header.count), uint(case, "count", name), "{name}");
        assert_eq!(
            u64::from(header.version),
            uint(case, "version", name),
            "{name}"
        );
        assert_eq!(header.to_bytes().as_slice(), header_hex, "{name}");

        let decoded = binary::decode(&frame, None).unwrap_or_else(|e| panic!("{name}: {e}"));
        let Decoded::Frame(decoded) = decoded else {
            panic!("{name}: a valid frame was ignored");
        };
        let expected = match header.msg_type {
            binary::MSG_PARTICLE_POSITIONS => BinaryFrame::ParticlePositions {
                tick: header.tick,
                version: header.version,
                positions: f32_triples(member(case, "positions", name), name),
            },
            binary::MSG_SURFACE_TOPOLOGY => BinaryFrame::SurfaceTopology {
                tick: header.tick,
                version: header.version,
                indices: list(case, "indices", name)
                    .iter()
                    .map(|i| u32::try_from(i.as_u64().expect("index")).expect("u32 index"))
                    .collect(),
            },
            other => panic!("{name}: msg_type {other} is not a v1 frame"),
        };
        assert_eq!(decoded, expected, "{name}");
        // Encoding the decoded frame, and encoding from the listed values, gives the vector.
        assert_eq!(
            decoded.encode().unwrap_or_else(|e| panic!("{name}: {e}")),
            frame,
            "{name}"
        );
        assert_eq!(
            expected.encode().unwrap_or_else(|e| panic!("{name}: {e}")),
            frame,
            "{name}"
        );
    }
}

#[test]
fn ws_binary_invalid_frames_are_discarded_for_the_listed_reason() {
    let vector = read_contract_json(WS_VECTOR);
    let cases = list(&vector, "invalid", WS_VECTOR);
    assert!(
        cases.len() >= 13,
        "the vector has {} invalid frames",
        cases.len()
    );
    let mut reasons_seen = std::collections::BTreeSet::new();
    for case in cases {
        let name = text(case, "name", WS_VECTOR);
        let frame = hex_bytes(case, "frame_hex", name);
        assert_eq!(
            frame.len() as u64,
            uint(case, "frame_length", name),
            "{name}"
        );
        let reason = text(case, "reason", name);
        let particle_count = case
            .get("context")
            .map(|context| u32::try_from(uint(context, "particle_count", name)).expect("u32"));
        let outcome = binary::decode(&frame, particle_count);
        reasons_seen.insert(reason.to_owned());
        match text(case, "expected_action", name) {
            "ignore" => {
                assert_eq!(reason, "unknown_msg_type", "{name}");
                assert!(
                    matches!(outcome, Ok(Decoded::Ignored { .. })),
                    "{name}: expected the frame to be ignored, got {outcome:?}"
                );
            }
            "discard" => {
                let error = match outcome {
                    Err(error) => error,
                    Ok(decoded) => panic!("{name}: the frame was accepted: {decoded:?}"),
                };
                assert_eq!(error.reason(), reason, "{name}: {error}");
                if let Some(count) = particle_count {
                    // Checks 8 and 9 need the scene: without it the frame decodes, and the
                    // deferred check gives the same reason.
                    let Ok(Decoded::Frame(deferred)) = binary::decode(&frame, None) else {
                        panic!("{name}: a context-only defect was found without the context");
                    };
                    let late: BinaryFrameError = deferred.check_against(count).unwrap_err();
                    assert_eq!(late, error, "{name}");
                }
            }
            other => panic!("{name}: unknown expected_action `{other}`"),
        }
    }
    // The vector exercises every reason of the check order.
    for reason in CHECK_ORDER {
        assert!(
            reasons_seen.contains(reason),
            "no invalid vector for reason `{reason}`"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// session-log-chain.* and state-hash.json
// ---------------------------------------------------------------------------------------------

const CHAIN_EXPECTED: &str = "vectors/session-log-chain.expected.json";

fn report_json(report: &VerifyReport) -> Value {
    serde_json::to_value(report).expect("a verify report serializes")
}

/// Verifies `data` through the three entry points and checks that they agree.
fn verify_every_way(data: &[u8], context: &str) -> VerifyReport {
    let whole = verify_log_bytes(data);
    // The pure function over an iterator of lines.
    let (lines, tail) = split_lines(data);
    let by_lines = verify_chain(lines.iter().copied(), tail.len() as u64);
    assert_eq!(
        by_lines, whole,
        "{context}: verify_chain differs from verify_log_bytes"
    );
    // The incremental verifier fed in awkward chunk sizes.
    for chunk_size in [1usize, 7, 64, 4096] {
        let mut verifier = ChainVerifier::new();
        for chunk in data.chunks(chunk_size) {
            verifier.push(chunk);
        }
        assert_eq!(
            verifier.finish(),
            whole,
            "{context}: chunks of {chunk_size} bytes differ"
        );
    }
    whole
}

#[test]
fn session_log_chain_vector_verifies_line_by_line() {
    let expected = read_contract_json(CHAIN_EXPECTED);
    let file_name = text(&expected, "file", CHAIN_EXPECTED);
    let data = read_contract(&format!("vectors/{file_name}"));
    assert_eq!(
        data.len() as u64,
        uint(&expected, "file_length", CHAIN_EXPECTED)
    );
    assert_eq!(
        sha256_hex(&data),
        text(&expected, "file_sha256", CHAIN_EXPECTED)
    );
    assert_eq!(
        GENESIS_PREV.to_hex(),
        text(&expected, "genesis_prev", CHAIN_EXPECTED)
    );

    let (lines, tail) = split_lines(&data);
    assert!(tail.is_empty(), "the vector ends with a line feed");
    let records = list(&expected, "records", CHAIN_EXPECTED);
    assert_eq!(lines.len(), records.len());
    let mut writer = ChainWriter::new();
    for (line, record) in lines.iter().zip(records) {
        let seq = uint(record, "seq", CHAIN_EXPECTED);
        let context = format!("record {seq}");
        assert_eq!(
            line.len() as u64,
            uint(record, "line_length", &context),
            "{context}"
        );
        assert_eq!(
            sha256_hex(line),
            text(record, "line_sha256", &context),
            "{context}"
        );
        let parsed = parse_record(line).unwrap_or_else(|e| panic!("{context}: {e}"));
        assert_eq!(parsed.seq, seq, "{context}");
        assert_eq!(
            parsed.body.kind().as_str(),
            text(record, "kind", &context),
            "{context}"
        );
        assert_eq!(
            parsed.prev.to_hex(),
            text(record, "prev", &context),
            "{context}"
        );
        // Writing the parsed record again reproduces the line of the vector byte for byte
        // (member order, compact form, number spelling) and therefore the same chain. The
        // contract does not require a writer to spell a record like the generator does; this
        // is a regression check of the DTO serialization, stronger than a value comparison.
        let written = writer
            .append(parsed.t_ns, parsed.body.clone())
            .unwrap_or_else(|e| {
                panic!("{context}: the writer refuses a record of the vector: {e}")
            });
        assert_eq!(written.seq, seq, "{context}");
        assert_eq!(
            written.line.as_bytes(),
            *line,
            "{context}: the writer spells the record differently"
        );
        assert_eq!(
            written.sha256.to_hex(),
            text(record, "line_sha256", &context),
            "{context}"
        );
    }
    assert_eq!(
        writer.last_record_sha256().map(|h| h.to_hex()).as_deref(),
        Some(text(&expected, "last_record_sha256", CHAIN_EXPECTED))
    );
    assert!(writer.is_closed(), "the vector ends with session_end");
    assert_eq!(
        parse_record(lines[0]).expect("record 0").body.kind(),
        RecordKind::SessionStart
    );

    let report = verify_every_way(&data, file_name);
    assert_eq!(
        report_json(&report),
        *member(&expected, "expected", CHAIN_EXPECTED)
    );
    assert_eq!(
        report.last_record_sha256.map(|h| h.to_hex()).as_deref(),
        Some(text(&expected, "last_record_sha256", CHAIN_EXPECTED))
    );
    assert!(report.is_replayable() && !report.is_truncated());
}

#[test]
fn session_log_chain_negative_files_give_the_expected_verdicts() {
    let expected = read_contract_json(CHAIN_EXPECTED);
    let negative = member(&expected, "negative", CHAIN_EXPECTED);

    let truncated = member(negative, "truncated", CHAIN_EXPECTED);
    let data = read_contract(&format!("vectors/{}", text(truncated, "file", "truncated")));
    let report = verify_every_way(&data, "truncated");
    assert_eq!(
        report_json(&report),
        *member(truncated, "expected", "truncated")
    );
    assert!(
        report.is_truncated(),
        "the truncated file must be reported as truncated"
    );
    assert_eq!(
        report.records,
        uint(truncated, "expected_complete_records", "truncated")
    );
    assert_eq!(
        report.truncated_tail_bytes,
        uint(truncated, "expected_truncated_tail_bytes", "truncated")
    );

    let tampered = member(negative, "tampered", CHAIN_EXPECTED);
    let data = read_contract(&format!("vectors/{}", text(tampered, "file", "tampered")));
    let report = verify_every_way(&data, "tampered");
    assert_eq!(
        report_json(&report),
        *member(tampered, "expected", "tampered")
    );
    assert_eq!(
        report.first_broken_seq,
        Some(uint(tampered, "expected_first_broken_seq", "tampered")),
        "the first broken record is the one after the edited line"
    );
    assert!(!report.is_replayable());
}

#[test]
fn session_log_chain_cases_give_the_expected_result() {
    let expected = read_contract_json(CHAIN_EXPECTED);
    let cases = list(&expected, "cases", CHAIN_EXPECTED);
    assert!(cases.len() >= 22, "the vector has {} cases", cases.len());
    let mut verdicts = std::collections::BTreeSet::new();
    let mut reasons = std::collections::BTreeSet::new();
    for case in cases {
        let name = text(case, "name", CHAIN_EXPECTED);
        let content = hex_bytes(case, "content_hex", name);
        assert_eq!(
            content.len() as u64,
            uint(case, "content_length", name),
            "{name}"
        );
        let report = verify_every_way(&content, name);
        let want = member(case, "expected", name);
        assert_eq!(
            report_json(&report),
            *want,
            "{name}: {}",
            text(case, "why", name)
        );
        verdicts.insert(report.verdict.as_str());
        if let Some(reason) = report.reason {
            reasons.insert(reason.as_str());
        }
    }
    assert_eq!(
        verdicts.len(),
        4,
        "the cases cover the four verdicts: {verdicts:?}"
    );
    // `line_too_long` needs a file of more than 1 MiB and has no vector; it is covered by a
    // unit test of the module.
    assert_eq!(
        reasons.len(),
        7,
        "the cases cover seven of the eight reasons: {reasons:?}"
    );
}

#[test]
fn state_hash_vectors() {
    const FILE: &str = "vectors/state-hash.json";
    let vector = read_contract_json(FILE);
    let cases = list(&vector, "vectors", FILE);
    assert!(cases.len() >= 5);
    for case in cases {
        let name = text(case, "name", FILE);
        let positions = f32_triples(member(case, "positions", name), name);
        assert_eq!(
            positions.len() as u64,
            uint(case, "particle_count", name),
            "{name}"
        );
        let mut removed = vec![false; uint(case, "tet_count", name) as usize];
        for index in list(case, "removed_tets", name) {
            removed[index.as_u64().expect("tetrahedron index") as usize] = true;
        }
        let digest = state_sha256(&positions, &removed);
        assert_eq!(digest.to_hex(), text(case, "sha256", name), "{name}");
        // The preimage of the vector hashes to the same value, so the layout is the same.
        let preimage = hex_bytes(case, "preimage_hex", name);
        assert_eq!(
            preimage.len() as u64,
            uint(case, "preimage_length", name),
            "{name}"
        );
        assert_eq!(Sha256Hex::of(&preimage), digest, "{name}");
        assert!(
            preimage.ends_with(&hex_bytes(case, "bitmap_hex", name)),
            "{name}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// signed-envelope.json and ed25519-small-order-keys.json
// ---------------------------------------------------------------------------------------------

const SIGNED_VECTOR: &str = "vectors/signed-envelope.json";

fn key_bytes(value: &Value, name: &str, context: &str) -> [u8; 32] {
    hex_bytes(value, name, context)
        .try_into()
        .unwrap_or_else(|_| panic!("{context}: `{name}` is not 32 bytes"))
}

fn ring_with(key_id: &KeyId, public_key_hex: &str, usages: &[KeyUsage]) -> KeyRing {
    let mut ring = KeyRing::new();
    ring.insert_hex(key_id.clone(), public_key_hex, usages)
        .unwrap_or_else(|e| panic!("the test key is refused: {e}"));
    ring
}

fn envelope_of(case: &Value, context: &str) -> SignedEnvelope {
    let bytes = serde_json::to_vec(member(case, "envelope", context)).expect("envelope JSON");
    decode(&bytes).unwrap_or_else(|e| panic!("{context}: the envelope does not decode: {e}"))
}

#[test]
fn signed_envelope_documents_verify_and_return_the_exact_payload() {
    let vector = read_contract_json(SIGNED_VECTOR);
    let key_id = KeyId::new(text(&vector, "key_id", SIGNED_VECTOR)).expect("key id of the vector");
    let public_key_hex = text(&vector, "public_key_hex", SIGNED_VECTOR);
    assert_eq!(
        base64url_decode(text(&vector, "public_key_base64url", SIGNED_VECTOR)).expect("base64url"),
        hex_bytes(&vector, "public_key_hex", SIGNED_VECTOR)
    );
    let ring = ring_with(&key_id, public_key_hex, &[KeyUsage::Ticket, KeyUsage::Ota]);

    let documents = list(&vector, "documents", SIGNED_VECTOR);
    assert_eq!(documents.len(), 2);
    for document in documents {
        let name = text(document, "name", SIGNED_VECTOR);
        let payload = hex_bytes(document, "payload_hex", name);
        assert_eq!(
            payload,
            text(document, "payload_utf8", name).as_bytes(),
            "{name}"
        );
        assert_eq!(
            sha256_hex(&payload),
            text(document, "payload_sha256", name),
            "{name}"
        );
        let signature = hex_bytes(document, "signature_hex", name);
        let envelope = envelope_of(document, name);
        assert_eq!(envelope.key_id, key_id, "{name}");
        assert_eq!(
            base64url_decode(&envelope.sig).expect("sig"),
            signature,
            "{name}"
        );
        // The envelope is exactly base64url of the payload and of the signature.
        let signature_array: [u8; 64] = signature.clone().try_into().expect("64-byte signature");
        assert_eq!(
            SignedEnvelope::from_parts(&payload, &signature_array, key_id.clone()),
            envelope,
            "{name}"
        );

        let (usage, schema) = match text(document, "payload_schema", name) {
            "rehearsal-ticket" => (KeyUsage::Ticket, "rehearsal-ticket"),
            "ota-manifest" => (KeyUsage::Ota, "ota-manifest"),
            other => {
                panic!("{name}: the vector carries a document this crate does not know: {other}")
            }
        };
        // Verification returns the exact signed bytes, not a re-serialization.
        assert_eq!(
            envelope.verify(&ring, usage).expect("the vector verifies"),
            payload,
            "{name}"
        );
        // The raw signature also verifies as a detached signature over the payload.
        verify_detached(
            &key_bytes(&vector, "public_key_hex", name),
            &payload,
            &signature,
        )
        .unwrap_or_else(|e| panic!("{name}: {e}"));

        match schema {
            "rehearsal-ticket" => {
                let verified = open_signed::<RehearsalTicket>(&envelope, &ring)
                    .unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(verified.payload, payload);
                assert_eq!(
                    verified.payload_sha256.to_hex(),
                    text(document, "payload_sha256", name)
                );
                assert_eq!(verified.key_id, key_id);
                assert_eq!(verified.document.authorized_users.len(), 2);
                // A ticket is not an OTA manifest: the same envelope opened as one is refused
                // (here already because the key use is checked first with a ticket-only ring).
                let ticket_only = ring_with(&key_id, public_key_hex, &[KeyUsage::Ticket]);
                let as_ota = open_signed::<OtaManifest>(&envelope, &ticket_only).unwrap_err();
                assert_eq!(as_ota.code().map(|c| c.as_str()), Some("unknown_key"));
                let as_ota = open_signed::<OtaManifest>(&envelope, &ring).unwrap_err();
                assert_eq!(
                    as_ota.code().map(|c| c.as_str()),
                    Some("unsupported_format")
                );
            }
            _ => {
                let verified = open_signed::<OtaManifest>(&envelope, &ring)
                    .unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(verified.payload, payload);
                assert_eq!(verified.document.artifacts.len(), 1);
            }
        }
    }
}

#[test]
fn signed_envelope_detached_signature_vector() {
    let vector = read_contract_json(SIGNED_VECTOR);
    let key = key_bytes(&vector, "public_key_hex", SIGNED_VECTOR);
    let detached = member(&vector, "detached", SIGNED_VECTOR);
    let message = hex_bytes(detached, "message_hex", "detached");
    assert_eq!(
        message,
        text(detached, "message_utf8", "detached").as_bytes()
    );
    let signature = hex_bytes(detached, "signature_hex", "detached");
    assert_eq!(verify_detached(&key, &message, &signature), Ok(()));

    // The final line feed is part of the signed bytes.
    assert_eq!(message.last(), Some(&b'\n'));
    assert_eq!(
        verify_detached(&key, &message[..message.len() - 1], &signature),
        Err(SignatureError::Mismatch)
    );
    let mut flipped = signature.clone();
    flipped[40] ^= 0x80;
    assert_eq!(
        verify_detached(&key, &message, &flipped),
        Err(SignatureError::Mismatch)
    );
    assert_eq!(
        verify_detached(&key, &message, &signature[..63]),
        Err(SignatureError::InvalidSignatureLength)
    );
}

#[test]
fn signed_envelope_must_fail_vectors_do_not_verify() {
    let vector = read_contract_json(SIGNED_VECTOR);
    let key_id = KeyId::new(text(&vector, "key_id", SIGNED_VECTOR)).expect("key id");
    let cases = list(&vector, "must_fail", SIGNED_VECTOR);
    assert!(cases.len() >= 4);
    for case in cases {
        let name = text(case, "name", SIGNED_VECTOR);
        // Every case is a well-formed envelope: it passes step 0 and fails at step 2.
        let envelope = envelope_of(case, name);
        let ring = ring_with(
            &key_id,
            text(case, "public_key_hex", name),
            &[KeyUsage::Ticket],
        );
        assert_eq!(
            envelope.verify(&ring, KeyUsage::Ticket),
            Err(EnvelopeError::Verify(VerifyError::SignatureInvalid)),
            "{name}: {}",
            text(case, "why", name)
        );
        let error = open_signed::<RehearsalTicket>(&envelope, &ring).unwrap_err();
        assert_eq!(
            error.code().map(|c| c.as_str()),
            Some("signature_invalid"),
            "{name}"
        );
        // Without the key in the store the answer is unknown_key, never an acceptance.
        assert_eq!(
            envelope.verify(&KeyRing::new(), KeyUsage::Ticket),
            Err(EnvelopeError::Verify(VerifyError::UnknownKey)),
            "{name}"
        );
    }
}

#[test]
fn small_order_public_keys_never_enter_the_trust_store() {
    const FILE: &str = "vectors/ed25519-small-order-keys.json";
    let vector = read_contract_json(FILE);
    let id = KeyId::new("candidate").expect("key id");
    let mut rejected = 0;
    for group in ["must_reject", "must_reject_not_on_curve"] {
        for case in list(&vector, group, FILE) {
            let name = text(case, "name", FILE);
            let key_hex = text(case, "public_key_hex", name);
            let mut ring = KeyRing::new();
            let outcome = ring.insert_hex(id.clone(), key_hex, &[KeyUsage::Ticket]);
            assert!(
                matches!(outcome, Err(KeyRingError::RejectedKey { .. })),
                "{name}: a degenerate key was loaded: {outcome:?}"
            );
            assert!(ring.is_empty(), "{name}");
            // Its key id is therefore unknown.
            assert_eq!(
                ring.verify(&id, KeyUsage::Ticket, b"message", &[0u8; 64]),
                Err(VerifyError::UnknownKey),
                "{name}"
            );
            // The detached verifier applies the same rule.
            let error = verify_detached(&key_bytes(case, "public_key_hex", name), b"", &[0u8; 64]);
            assert!(
                matches!(
                    error,
                    Err(SignatureError::WeakPublicKey | SignatureError::InvalidPublicKey)
                ),
                "{name}: {error:?}"
            );
            rejected += 1;
        }
    }
    assert!(
        rejected >= 15,
        "only {rejected} degenerate keys in the vector"
    );

    for case in list(&vector, "must_accept", FILE) {
        let name = text(case, "name", FILE);
        let mut ring = KeyRing::new();
        ring.insert_hex(
            id.clone(),
            text(case, "public_key_hex", name),
            &[KeyUsage::Ticket],
        )
        .unwrap_or_else(|e| panic!("{name}: a valid key was refused: {e}"));
    }

    // The signature a lenient verifier accepts for every message is never accepted here.
    let lenient = member(&vector, "lenient_signature", FILE);
    let key = key_bytes(lenient, "public_key_hex", "lenient_signature");
    let signature = hex_bytes(lenient, "signature_hex", "lenient_signature");
    for message in list(lenient, "messages_hex", "lenient_signature") {
        let message = hex::decode(message.as_str().expect("hex message")).expect("hex");
        assert_eq!(
            verify_detached(&key, &message, &signature),
            Err(SignatureError::WeakPublicKey)
        );
    }
}

// ---------------------------------------------------------------------------------------------
// hand-poses.json
// ---------------------------------------------------------------------------------------------

const HAND_VECTOR: &str = "vectors/hand-poses.json";

/// The vector lists coordinates and features rounded to six decimals. A coordinate read as
/// f32 is within 0.5e-6 (rounding of the vector) + 4e-9 (f32 rounding below 0.13 m) of the
/// model value, so a distance between two joints is within 2 x sqrt(3) x 0.5e-6 < 1.8e-6 m of
/// the model distance, and its listed value within another 0.5e-6. 3e-6 covers both.
const DISTANCE_TOLERANCE_M: f32 = 3e-6;

fn joints_of(value: &Value, context: &str) -> [Vec3; JOINT_COUNT] {
    let triples = f32_triples(member(value, "joints", context), context);
    let array: [[f32; 3]; JOINT_COUNT] = triples
        .try_into()
        .unwrap_or_else(|_| panic!("{context}: expected {JOINT_COUNT} joints"));
    array.map(Vec3::from_array)
}

fn finger_name(finger: Finger) -> &'static str {
    match finger {
        Finger::Thumb => "thumb",
        Finger::Index => "index",
        Finger::Middle => "middle",
        Finger::Ring => "ring",
        Finger::Little => "little",
    }
}

fn check_features(
    joints: &[Vec3; JOINT_COUNT],
    handedness: Handedness,
    features: &Value,
    context: &str,
) {
    let number = |value: &Value, name: &str| {
        member(value, name, context)
            .as_f64()
            .unwrap_or_else(|| panic!("{context}: `{name}` is not a number")) as f32
    };
    let aperture = synth_hand::pinch_aperture(joints);
    assert!(
        (aperture - number(features, "pinch_aperture_m")).abs() <= DISTANCE_TOLERANCE_M,
        "{context}: pinch aperture {aperture}"
    );
    let normal = synth_hand::palm_normal(joints, handedness)
        .unwrap_or_else(|| panic!("{context}: degenerate palm"));
    let listed = f32_triples(
        &Value::Array(vec![member(features, "palm_normal", context).clone()]),
        context,
    )[0];
    // A unit normal from joints known to 0.5e-6 m over lever arms of about 0.07 m is good to
    // roughly 2e-5; the listed value adds 0.5e-6.
    assert!(
        (normal - Vec3::from_array(listed)).abs().max_element() <= 5e-5,
        "{context}: palm normal {normal} against {listed:?}"
    );
    let tips = member(features, "tip_to_palm_m", context);
    let ratios = member(features, "extension_ratio", context);
    for finger in Finger::ALL {
        let name = finger_name(finger);
        let tip = synth_hand::tip_to_palm(joints, finger);
        assert!(
            (tip - number(tips, name)).abs() <= DISTANCE_TOLERANCE_M,
            "{context}: tip_to_palm of {name} is {tip}"
        );
        // A ratio of two lengths of at least 0.06 m, each good to 3e-6 m: about 1e-4.
        let ratio = synth_hand::extension_ratio(joints, finger);
        assert!(
            (ratio - number(ratios, name)).abs() <= 2e-4,
            "{context}: extension_ratio of {name} is {ratio}"
        );
    }
}

#[test]
fn hand_poses_vector_is_the_embedded_one_and_matches_the_model() {
    let on_disk = read_contract(HAND_VECTOR);
    assert_eq!(
        on_disk,
        HAND_POSES_JSON.as_bytes(),
        "the crate was built with another copy of {HAND_VECTOR}; rebuild it"
    );
    let vector = read_contract_json(HAND_VECTOR);
    assert_eq!(text(&vector, "units", HAND_VECTOR), "m");
    let names: Vec<&str> = list(&vector, "joint_names", HAND_VECTOR)
        .iter()
        .map(|n| n.as_str().expect("joint name"))
        .collect();
    let ours: Vec<&str> = HandJoint::ALL.iter().map(|j| j.name()).collect();
    assert_eq!(
        names, ours,
        "joint order of the vector against HandJoint::ALL"
    );

    let hand = SynthHand::from_json(HAND_POSES_JSON).expect("the vector loads");
    assert_eq!(&hand, SynthHand::embedded());
    let right = member(&vector, "right", HAND_VECTOR);
    let poses = right.as_object().expect("`right` is an object");
    assert_eq!(
        poses.len(),
        PoseKind::ALL.len(),
        "the vector has poses this crate does not know"
    );
    for &kind in PoseKind::ALL {
        let context = format!("right.{kind}");
        let entry = member(right, kind.as_str(), HAND_VECTOR);
        let listed = joints_of(entry, &context);
        let canonical = hand.canonical(kind, Handedness::Right);
        // Same decimal, same conversion to binary32: the joints are identical.
        assert_eq!(canonical, listed, "{context}");
        assert_eq!(canonical[HandJoint::Palm.index()], Vec3::ZERO, "{context}");
        check_features(
            &canonical,
            Handedness::Right,
            member(entry, "features", &context),
            &context,
        );
    }
}

#[test]
fn hand_poses_left_hand_rule() {
    let vector = read_contract_json(HAND_VECTOR);
    let check = member(&vector, "left_check", HAND_VECTOR);
    let pose_name = text(check, "pose", "left_check");
    let kind = *PoseKind::ALL
        .iter()
        .find(|k| k.as_str() == pose_name)
        .unwrap_or_else(|| panic!("left_check uses an unknown pose `{pose_name}`"));
    let hand = SynthHand::embedded();
    let left = hand.canonical(kind, Handedness::Left);
    assert_eq!(left, joints_of(check, "left_check"));
    assert_eq!(
        left,
        synth_hand::mirror(&hand.canonical(kind, Handedness::Right))
    );
    check_features(
        &left,
        Handedness::Left,
        member(check, "features", "left_check"),
        "left_check",
    );
    // Placing a left hand with the identity is the mirrored canonical pose itself: mirror
    // first, then rotate, then translate.
    let placed = hand.pose_joints(kind, Handedness::Left, Vec3::ZERO, glam::Quat::IDENTITY);
    assert_eq!(placed, left);
    // Both palms face down (-Y) in the canonical frame, although the cross product that
    // gives the normal has its operands swapped for the left hand.
    for handedness in [Handedness::Left, Handedness::Right] {
        let joints = hand.canonical(kind, handedness);
        let normal = synth_hand::palm_normal(&joints, handedness).expect("palm normal");
        assert!(normal.y < -0.99, "{handedness}: palm normal {normal}");
    }
}

#[test]
fn hand_poses_keep_bone_lengths_and_order_the_pinch_aperture() {
    let hand = SynthHand::embedded();
    let reference = synth_hand::bone_lengths(&hand.canonical(PoseKind::Open, Handedness::Right));
    for &kind in PoseKind::ALL {
        for handedness in [Handedness::Left, Handedness::Right] {
            let lengths = synth_hand::bone_lengths(&hand.canonical(kind, handedness));
            for (i, (length, expected)) in lengths.iter().zip(&reference).enumerate() {
                // Two distances of the same rigid bone, each within 1.8e-6 m of the model.
                assert!(
                    (length - expected).abs() <= 2.0 * DISTANCE_TOLERANCE_M,
                    "bone {:?} of {handedness} {kind}: {length} against {expected}",
                    synth_hand::BONES[i]
                );
                assert!(
                    *length > 0.015,
                    "bone {:?} is implausibly short",
                    synth_hand::BONES[i]
                );
            }
        }
    }
    let aperture = |kind| synth_hand::pinch_aperture(&hand.canonical(kind, Handedness::Right));
    assert!(
        aperture(PoseKind::Pinch) < 0.01,
        "pinch aperture {}",
        aperture(PoseKind::Pinch)
    );
    assert!(
        aperture(PoseKind::Open) > 0.05,
        "open aperture {}",
        aperture(PoseKind::Open)
    );
    assert!(aperture(PoseKind::Pinch) < aperture(PoseKind::Open));
}
