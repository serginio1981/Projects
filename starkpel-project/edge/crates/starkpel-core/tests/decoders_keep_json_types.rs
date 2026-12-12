//! Every decoder of the crate refuses a document that has the right values under the wrong
//! JSON types.
//!
//! `serde` reads a derived struct from the array of its members, and the tag of a nested enum
//! from the index of the variant. `tests/contract_conformance.rs` checks that
//! [`starkpel_core::decode`] refuses both; the decoders with their own error mapping
//! (WebSocket frames, MQTT payloads, session-log lines, signed payloads, case manifests) do
//! not go through `decode`, so each is driven here with the examples of the contracts.

mod common;

use common::{list_contract_dir, member_array_mutants, read_contract};
use serde_json::Value;
use starkpel_core::manifest::{decode_manifest, ManifestError};
use starkpel_core::mqtt::{self, MqttMessage, Received};
use starkpel_core::session_log::{
    parse_record, record_conforms, split_lines, verify_log_bytes, RecordError, Verdict,
};
use starkpel_core::ws::{
    decode_client_frame, decode_server_frame, ServerFrame, ServerFrameError, WsErrorCode,
    EVENT_KINDS,
};
use starkpel_core::{crypto, decode};

fn examples(schema: &str) -> Vec<(String, Vec<u8>)> {
    let files: Vec<(String, Vec<u8>)> = list_contract_dir(&format!("examples/valid/{schema}"))
        .into_iter()
        .filter(|name| name.ends_with(".json"))
        .map(|name| {
            let path = format!("examples/valid/{schema}/{name}");
            let bytes = read_contract(&path);
            (path, bytes)
        })
        .collect();
    assert!(
        files.len() >= 2,
        "`{schema}` has {} valid examples",
        files.len()
    );
    files
}

fn json(bytes: &[u8], context: &str) -> Value {
    serde_json::from_slice(bytes).unwrap_or_else(|e| panic!("{context} is not JSON: {e}"))
}

fn text(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("a JSON value serializes")
}

#[test]
fn client_frames() {
    let mut tried = 0;
    for (file, bytes) in examples("ws-client-message") {
        let message = decode_client_frame(&bytes).unwrap_or_else(|e| panic!("{file}: {e}"));
        let written = serde_json::to_vec(&message).expect("message");
        for (pointer, mutant) in member_array_mutants(&json(&bytes, &file), &written) {
            let error = decode_client_frame(&text(&mutant))
                .expect_err(&format!("{file}: accepted with an array at `{pointer}`"));
            assert_eq!(
                error.code,
                WsErrorCode::InvalidMessage,
                "{file} at `{pointer}`: {error}"
            );
            tried += 1;
        }
    }
    assert!(tried >= 20, "only {tried} mutants");
}

#[test]
fn server_frames() {
    let mut tried = 0;
    let mut tags = 0;
    for (file, bytes) in examples("ws-server-message") {
        let document = json(&bytes, &file);
        let Ok(ServerFrame::Message(message)) = decode_server_frame(&bytes) else {
            panic!("{file}: a valid example does not decode");
        };
        let written = serde_json::to_vec(&message).expect("message");
        for (pointer, mutant) in member_array_mutants(&document, &written) {
            // Below `view_set` the document is free JSON for this crate (see the README).
            if pointer.starts_with("/data/display/view_set/") {
                continue;
            }
            let result = decode_server_frame(&text(&mutant));
            assert!(
                matches!(result, Err(ServerFrameError::Contract(_))),
                "{file}: an array at `{pointer}` gives {result:?}"
            );
            tried += 1;
        }
        // The kind of an event as the index of its variant.
        if document["type"] == "event" {
            for index in 0..EVENT_KINDS.len() {
                let mut mutant = document.clone();
                mutant["data"]["kind"] = Value::from(index);
                let result = decode_server_frame(&text(&mutant));
                assert!(
                    matches!(result, Err(ServerFrameError::Contract(_))),
                    "{file}: `kind` = {index} gives {result:?}"
                );
                tags += 1;
            }
        }
    }
    assert!(
        tried >= 100 && tags >= 8,
        "only {tried} mutants and {tags} numeric kinds"
    );
}

#[test]
fn session_log_records() {
    let vector = read_contract("vectors/session-log-chain.jsonl");
    let (lines, tail) = split_lines(&vector);
    assert!(tail.is_empty() && lines.len() >= 3, "unexpected vector");
    let mut tried = 0;
    for (seq, line) in lines.iter().enumerate() {
        let record = parse_record(line).unwrap_or_else(|e| panic!("vector record {seq}: {e}"));
        let written = serde_json::to_vec(&record).expect("record");
        for (pointer, mutant) in member_array_mutants(&json(line, "vector record"), &written) {
            let mutant = text(&mutant);
            let result = parse_record(&mutant);
            assert!(
                matches!(result, Err(RecordError::Shape(_))),
                "record {seq}: an array at `{pointer}` gives {result:?}"
            );
            assert!(!record_conforms(seq as u64, &mutant));
            tried += 1;
        }
    }
    assert!(tried >= 20, "only {tried} mutants");

    // In a chain, such a record does not change the verdict: the chain is about bytes. It is
    // listed in `schema_errors`, as a JSON Schema validator would list it.
    let first = lines[0];
    let mut second = json(lines[1], "vector record 1");
    let written = serde_json::to_vec(&parse_record(lines[1]).expect("record 1")).expect("record");
    let mutants = member_array_mutants(&second, &written);
    let (_, with_array_data) = mutants
        .iter()
        .find(|(pointer, _)| pointer == "/data")
        .expect("record 1 has an object in `data`");
    second = with_array_data.clone();
    second["prev"] = Value::from(crypto::sha256_hex(first));
    let mut log = first.to_vec();
    log.push(b'\n');
    log.extend(text(&second));
    log.push(b'\n');
    let report = verify_log_bytes(&log);
    assert_eq!((report.verdict, report.records), (Verdict::Incomplete, 2));
    assert_eq!(report.schema_errors, vec![1]);
    assert!(!report.is_replayable());
}

#[test]
fn mqtt_payloads() {
    let mut tried = 0;
    for (file, bytes) in examples("mqtt-envelope") {
        let message: MqttMessage = decode(&bytes).unwrap_or_else(|e| panic!("{file}: {e}"));
        let topic = message.topic();
        match mqtt::receive(&topic, &bytes) {
            Ok(Received::Message(received)) => assert_eq!(*received, message, "{file}"),
            other => panic!("{file}: a valid example gives {other:?}"),
        }
        let written = serde_json::to_vec(&message).expect("message");
        for (pointer, mutant) in member_array_mutants(&json(&bytes, &file), &written) {
            let result = mqtt::receive(&topic, &text(&mutant));
            assert!(
                result.is_err(),
                "{file}: an array at `{pointer}` gives {result:?}"
            );
            tried += 1;
        }
    }
    assert!(tried >= 30, "only {tried} mutants");
}

#[test]
fn case_manifests() {
    let mut tried = 0;
    for (file, bytes) in examples("case-manifest") {
        let manifest = decode_manifest(&bytes).unwrap_or_else(|e| panic!("{file}: {e}"));
        let written = serde_json::to_vec(&manifest).expect("manifest");
        for (pointer, mutant) in member_array_mutants(&json(&bytes, &file), &written) {
            let result = decode_manifest(&text(&mutant));
            assert!(
                matches!(result, Err(ManifestError::Invalid(_))),
                "{file}: an array at `{pointer}` gives {result:?}"
            );
            tried += 1;
        }
    }
    assert!(tried >= 40, "only {tried} mutants");
}
