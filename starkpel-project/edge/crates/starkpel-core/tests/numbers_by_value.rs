//! Numbers are judged as the JSON Schemas judge them: by value, and against the bounds of the
//! contract before any rounding.
//!
//! Two defects this file keeps from coming back:
//!
//! - an integer member written `12.0` or `1.2e1` was refused although it is an integer for
//!   JSON Schema (a Python writer produces `12.0` from a float);
//! - a number just beyond an inclusive bound (`1000.000000001` for a maximum of 1000) was
//!   rounded onto the bound when narrowed to binary32 and accepted.
//!
//! `tests/contract_conformance.rs` checks both through [`starkpel_core::decode`]; here every
//! decoder with its own error mapping is driven with the examples of the contracts.
//!
//! A third one came with the first fix: reading `-0.0` as the integer 0 lost the sign of a
//! binary32 negative zero, so a hand frame written to a session log was not read back bit for
//! bit.

mod common;

use common::{list_contract_dir, read_contract};
use serde_json::{json, Value};
use starkpel_core::common::Transform;
use starkpel_core::hand::HandFrame;
use starkpel_core::manifest::{decode_manifest, ManifestError};
use starkpel_core::mqtt::{self, MqttMessage, Received, Rejection, MAX_PAYLOAD_BYTES};
use starkpel_core::session_log::{
    parse_record, record_conforms, split_lines, verify_log_bytes, InvalidReason, LogBody,
    RecordError, Verdict,
};
use starkpel_core::ws::{
    decode_client_frame, decode_server_frame, ServerFrame, WsErrorCode,
    MAX_CLIENT_TEXT_MESSAGE_BYTES,
};
use starkpel_core::{crypto, decode, strict_json};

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

fn json_of(bytes: &[u8], context: &str) -> Value {
    serde_json::from_slice(bytes).unwrap_or_else(|e| panic!("{context} is not JSON: {e}"))
}

/// The same document with every integer written with a fraction (`12` becomes `12.0`), except
/// the members named in `keep`. Returns the text and how many numbers were rewritten.
fn integers_as_floats(document: &Value, keep: &[&str]) -> (Vec<u8>, usize) {
    fn rewrite(node: &mut Value, keep: &[&str], count: &mut usize) {
        match node {
            Value::Number(number) => {
                if let Some(n) = number.as_u64().filter(|n| *n < (1 << 53)) {
                    *node = json!(n as f64);
                    *count += 1;
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| rewrite(item, keep, count)),
            Value::Object(members) => {
                for (name, member) in members {
                    if !keep.contains(&name.as_str()) {
                        rewrite(member, keep, count);
                    }
                }
            }
            _ => {}
        }
    }
    let mut rewritten = document.clone();
    let mut count = 0;
    rewrite(&mut rewritten, keep, &mut count);
    let text = serde_json::to_vec(&rewritten).expect("a JSON value serializes");
    (text, count)
}

#[test]
fn the_rewriting_helper_really_writes_fractions() {
    let (text, count) = integers_as_floats(&json!({"a": 12, "b": [0, 1.5], "keep": 3}), &["keep"]);
    assert_eq!(
        String::from_utf8(text).expect("utf-8"),
        r#"{"a":12.0,"b":[0.0,1.5],"keep":3}"#
    );
    assert_eq!(count, 2);
}

#[test]
fn client_and_server_frames_read_integers_by_value() {
    let mut rewritten = 0;
    for (file, bytes) in examples("ws-client-message") {
        let expected = decode_client_frame(&bytes).unwrap_or_else(|e| panic!("{file}: {e}"));
        let (text, count) = integers_as_floats(&json_of(&bytes, &file), &[]);
        let message = decode_client_frame(&text).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(message, expected, "{file}");
        rewritten += count;
    }
    for (file, bytes) in examples("ws-server-message") {
        let expected = decode_server_frame(&bytes).unwrap_or_else(|e| panic!("{file}: {e}"));
        let (text, count) = integers_as_floats(&json_of(&bytes, &file), &["view_set"]);
        let message = decode_server_frame(&text).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(message, expected, "{file}");
        assert!(matches!(message, ServerFrame::Message(_)), "{file}");
        rewritten += count;
    }
    assert!(rewritten >= 100, "only {rewritten} integers were rewritten");

    // `ref_seq` of an error is the `seq` of the offending message, however it was written.
    let error = decode_client_frame(br#"{"type":"ping","seq":7.0,"t_ns":1,"data":{"x":1}}"#)
        .expect_err("a ping has no member `x`");
    assert_eq!(
        (error.code, error.ref_seq),
        (WsErrorCode::InvalidMessage, Some(7))
    );
    // A number that is not an integer is still not one.
    for seq in ["7.5", "-1", "1e400", "9007199254740992.0"] {
        let frame = format!(r#"{{"type":"ping","seq":{seq},"t_ns":1,"data":{{}}}}"#);
        let error = decode_client_frame(frame.as_bytes()).expect_err(seq);
        assert_eq!(error.code, WsErrorCode::InvalidMessage, "seq {seq}");
    }
}

#[test]
fn mqtt_payloads_read_integers_by_value() {
    let mut rewritten = 0;
    for (file, bytes) in examples("mqtt-envelope") {
        let expected: MqttMessage = decode(&bytes).unwrap_or_else(|e| panic!("{file}: {e}"));
        let topic = expected.topic();
        let (text, count) = integers_as_floats(&json_of(&bytes, &file), &[]);
        match mqtt::receive(&topic, &text) {
            Ok(Received::Message(received)) => assert_eq!(*received, expected, "{file}"),
            other => panic!("{file}: integers written as floats give {other:?}"),
        }
        rewritten += count;
    }
    assert!(rewritten >= 30, "only {rewritten} integers were rewritten");

    // The version reported for a desired state that does not validate is read by value too.
    let (file, bytes) = examples("mqtt-envelope")
        .into_iter()
        .find(|(_, bytes)| json_of(bytes, "example")["schema"] == "shadow-desired/1")
        .expect("an example of a desired state");
    let mut document = json_of(&bytes, &file);
    let topic = decode::<MqttMessage>(&bytes).expect("example").topic();
    document["data"]["version"] = json!(41.0);
    document["data"]["sim"] = json!("not an object");
    let text = serde_json::to_vec(&document).expect("document");
    match mqtt::receive(&topic, &text) {
        Err(Rejection::DesiredInvalid { version, .. }) => assert_eq!(version, 41, "{file}"),
        other => panic!("{file}: {other:?}"),
    }
}

#[test]
fn case_manifests_read_integers_by_value() {
    let mut rewritten = 0;
    for (file, bytes) in examples("case-manifest") {
        let expected = decode_manifest(&bytes).unwrap_or_else(|e| panic!("{file}: {e}"));
        let document = json_of(&bytes, &file);
        let (text, count) = integers_as_floats(&document, &[]);
        assert!(String::from_utf8_lossy(&text).contains("\"bundle_format\":1.0"));
        let manifest = decode_manifest(&text).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(manifest, expected, "{file}");
        rewritten += count;

        // The format is read by value: 2.0 is format 2, and 1.5 is not a format.
        let with_format = |format: Value| {
            let mut other = document.clone();
            other["bundle_format"] = format;
            decode_manifest(&serde_json::to_vec(&other).expect("document"))
        };
        assert_eq!(
            with_format(json!(2.0)),
            Err(ManifestError::UnsupportedFormat(2)),
            "{file}"
        );
        assert!(
            matches!(with_format(json!(1.5)), Err(ManifestError::Invalid(_))),
            "{file}"
        );
    }
    assert!(rewritten >= 40, "only {rewritten} integers were rewritten");
}

#[test]
fn session_log_records_keep_the_integer_literal_rule_only_for_seq_and_t_ns() {
    let vector = read_contract("vectors/session-log-chain.jsonl");
    let (lines, tail) = split_lines(&vector);
    assert!(tail.is_empty() && lines.len() >= 3, "unexpected vector");
    let mut rewritten = 0;
    for (seq, line) in lines.iter().enumerate() {
        let expected = parse_record(line).unwrap_or_else(|e| panic!("vector record {seq}: {e}"));
        let document = json_of(line, "vector record");
        // Every other integer may be written with a fraction, as the schema allows.
        let (text, count) = integers_as_floats(&document, &["seq", "t_ns"]);
        let record = parse_record(&text).unwrap_or_else(|e| panic!("vector record {seq}: {e}"));
        assert_eq!(record, expected, "vector record {seq}");
        assert!(record_conforms(seq as u64, &text));
        rewritten += count;
        // `seq` and `t_ns` must be integer literals (specs/session-log.md, section 1).
        for (name, literal) in [("seq", "1.2e1"), ("seq", "12.0"), ("t_ns", "5.0")] {
            let needle = format!("\"{name}\":");
            let text = String::from_utf8(line.to_vec()).expect("utf-8");
            let at = text.find(&needle).expect("member") + needle.len();
            let end = at + text[at..].find([',', '}']).expect("end of the number");
            let altered = format!("{}{literal}{}", &text[..at], &text[end..]);
            let result = parse_record(altered.as_bytes());
            assert!(
                matches!(&result, Err(RecordError::Shape(why)) if why.contains("integer literal")),
                "record {seq}, {name} = {literal}: {result:?}"
            );
        }
    }
    assert!(rewritten >= 10, "only {rewritten} integers were rewritten");

    // In a chain: a `seq` written `1.0` makes the file invalid (check 4 of section 7.1), and
    // an integer of `data` written with a fraction is not a schema error.
    let first = lines[0];
    let second = String::from_utf8(lines[1].to_vec()).expect("utf-8");
    assert!(second.contains("\"seq\":1,"), "unexpected vector record 1");
    let mut log = first.to_vec();
    log.push(b'\n');
    log.extend(second.replacen("\"seq\":1,", "\"seq\":1.0,", 1).as_bytes());
    log.push(b'\n');
    let report = verify_log_bytes(&log);
    assert_eq!(
        (report.verdict, report.reason),
        (Verdict::Invalid, Some(InvalidReason::Seq))
    );

    let (with_fractions, count) =
        integers_as_floats(&json_of(lines[1], "vector record 1"), &["seq", "t_ns"]);
    assert!(
        count >= 1,
        "vector record 1 has no integer besides seq and t_ns"
    );
    let mut document = json_of(&with_fractions, "rewritten record");
    document["prev"] = Value::from(crypto::sha256_hex(first));
    let mut log = first.to_vec();
    log.push(b'\n');
    log.extend(serde_json::to_vec(&document).expect("record"));
    log.push(b'\n');
    let report = verify_log_bytes(&log);
    assert_eq!((report.verdict, report.records), (Verdict::Incomplete, 2));
    assert_eq!(report.schema_errors, Vec::<u64>::new());
}

#[test]
fn numbers_keep_their_value_through_the_typed_decoding() {
    #[derive(serde::Deserialize, serde::Serialize, Debug, PartialEq)]
    #[serde(deny_unknown_fields)]
    struct Sample {
        count: u32,
        offset: i64,
        ratio: f64,
        narrow: f32,
        open: Value,
    }
    let read = |count: &str, offset: &str, ratio: &str| {
        strict_json::from_str::<Sample>(&format!(
            r#"{{"count":{count},"offset":{offset},"ratio":{ratio},"narrow":{ratio},"open":[{count},{ratio}]}}"#
        ))
    };
    let sample = read("12", "-3", "0.1").expect("plain literals");
    assert_eq!(
        sample,
        Sample {
            count: 12,
            offset: -3,
            ratio: 0.1,
            narrow: 0.1,
            open: json!([12, 0.1]),
        }
    );
    // Every spelling of the same integers gives the same value.
    for (count, offset) in [
        ("12.0", "-3.0"),
        ("1.2e1", "-0.3e1"),
        ("120e-1", "-30E-1"),
        ("0.0012E4", "-3.000"),
    ] {
        let other = read(count, offset, "0.1").unwrap_or_else(|e| panic!("{count} {offset}: {e}"));
        assert_eq!(other, sample, "{count} {offset}");
    }
    // In an integer member a negative zero is the integer 0. A document that has one is read
    // with every negative zero as 0 (see `negative_zero_is_read_back_bit_for_bit` for the
    // documents that do not).
    let zero = read("-0", "-0.0", "-0.0").expect("negative zero");
    assert_eq!((zero.count, zero.offset), (0, 0));
    assert!(zero.ratio == 0.0 && zero.ratio.is_sign_positive());
    assert_eq!(zero.open, json!([0, 0]));
    // A number binary32 cannot hold is refused, not stored as infinity.
    assert!(matches!(
        read("1", "1", "1.7976931348623157e308"),
        Err(strict_json::StrictJsonError::Decode(_))
    ));
    // What is not an integer, or does not fit, is refused with a typed error.
    for (count, offset) in [
        ("12.5", "0"),
        ("-1", "0"),
        ("4294967296", "0"),
        ("4294967296.0", "0"),
        ("1e400", "0"),
        ("0", "0.5"),
        ("0", "9223372036854775808"),
        ("0", "1e19"),
    ] {
        let result = read(count, offset, "0.1");
        assert!(
            matches!(result, Err(strict_json::StrictJsonError::Decode(_))),
            "{count} {offset}: {result:?}"
        );
    }
    // Binary64 members get the correctly rounded value of the literal, also for long ones.
    for literal in [
        "0.1",
        "2.2250738585072011e-308",
        "9007199254740993.5",
        "0.30000000000000004",
        "123456789012345678901234567890.123456789e-25",
        "8.98846567431158e37",
    ] {
        let sample = read("1", "1", literal).unwrap_or_else(|e| panic!("{literal}: {e}"));
        let expected: f64 = literal.parse().expect("a float literal");
        assert_eq!(sample.ratio.to_bits(), expected.to_bits(), "{literal}");
    }
}

/// A transform document with one member replaced.
fn transform(member: &str, value: &str) -> Result<Transform, starkpel_core::DecodeError> {
    let mut members = vec![
        ("translation", "[0,0,0]".to_owned()),
        ("rotation", "[0,0,0,1]".to_owned()),
        ("scale", "1".to_owned()),
    ];
    for (name, text) in &mut members {
        if *name == member {
            *text = value.to_owned();
        }
    }
    let text = members
        .iter()
        .map(|(name, text)| format!("\"{name}\":{text}"))
        .collect::<Vec<_>>()
        .join(",");
    decode(format!("{{{text}}}").as_bytes())
}

#[test]
fn bounds_are_checked_on_the_number_that_was_written() {
    // On the bound: accepted, and the stored binary32 is the bound.
    assert_eq!(transform("scale", "1000").expect("maximum").scale, 1000.0);
    assert_eq!(transform("scale", "1000.0").expect("maximum").scale, 1000.0);
    assert_eq!(
        transform("translation", "[-1000000,1e6,0]")
            .expect("bounds")
            .translation,
        [-1.0e6, 1.0e6, 0.0]
    );
    assert_eq!(
        transform("rotation", "[-1,0,0,0]").expect("bound").rotation,
        [-1.0, 0.0, 0.0, 0.0]
    );
    // Just inside the bound: accepted, although binary32 rounds it onto the bound.
    assert_eq!(
        transform("scale", "999.999999999").expect("inside").scale,
        1000.0
    );
    // Just beyond the bound: binary32 would round each of these onto the bound.
    for (member, value) in [
        ("scale", "1000.000000001"),
        ("scale", "1000.00003"),
        ("scale", "0"),
        ("scale", "-0.0"),
        ("scale", "-1e-50"),
        ("translation", "[1000000.03,0,0]"),
        ("translation", "[0,-1000000.000001,0]"),
        ("translation", "[0,0,1000000.00000001]"),
        ("rotation", "[1.00000003,0,0,0]"),
        ("rotation", "[0,0,0,-1.000000001]"),
    ] {
        let result = transform(member, value);
        assert!(result.is_err(), "{member} = {value}: {result:?}");
    }
    // A positive number below the smallest binary32 cannot be held where more than zero is
    // required: refused with its own message (declared difference with the schema).
    let error = transform("scale", "1e-50").expect_err("underflow");
    assert!(
        error.to_string().contains("too small for binary32"),
        "{error}"
    );

    // The same for a hand frame: confidence in [0, 1] and joint coordinates in [-1e6, 1e6].
    let (file, bytes) = examples("hand-frame")
        .into_iter()
        .find(|(_, bytes)| {
            json_of(bytes, "example")["hands"]
                .as_array()
                .is_some_and(|h| !h.is_empty())
        })
        .expect("an example with a hand");
    let document = json_of(&bytes, &file);
    let with = |pointer: &str, value: Value| {
        let mut other = document.clone();
        *other.pointer_mut(pointer).expect("pointer") = value;
        decode::<HandFrame>(&serde_json::to_vec(&other).expect("document"))
    };
    assert!(with("/hands/0/confidence", json!(1)).is_ok(), "{file}");
    assert!(with("/hands/0/confidence", json!(0)).is_ok(), "{file}");
    assert!(
        with("/hands/0/joints/25/2", json!(-1.0e6)).is_ok(),
        "{file}"
    );
    for (pointer, value) in [
        ("/hands/0/confidence", json!(1.000000001)),
        ("/hands/0/confidence", json!(-1e-50)),
        ("/hands/0/joints/0/0", json!(-1000000.03)),
        ("/hands/0/joints/25/2", json!(1000000.00000001)),
    ] {
        let result = with(pointer, value.clone());
        assert!(result.is_err(), "{file} {pointer} = {value}: {result:?}");
    }
}

#[test]
fn size_limits_are_inclusive() {
    // WebSocket text frames: exactly the limit is accepted, one byte more is fatal.
    let (file, bytes) = examples("ws-client-message").swap_remove(0);
    let padded = |length: usize| {
        let mut frame = bytes.clone();
        assert!(frame.len() < length, "{file} is larger than the limit");
        frame.resize(length, b' ');
        frame
    };
    assert_eq!(
        decode_client_frame(&padded(MAX_CLIENT_TEXT_MESSAGE_BYTES)),
        decode_client_frame(&bytes),
        "{file}"
    );
    assert!(decode_client_frame(&bytes).is_ok(), "{file}");
    let error = decode_client_frame(&padded(MAX_CLIENT_TEXT_MESSAGE_BYTES + 1))
        .expect_err("one byte over the limit");
    assert_eq!(error.code, WsErrorCode::MessageTooLarge);

    // MQTT payloads: the same on reception.
    let (file, bytes) = examples("mqtt-envelope").swap_remove(0);
    let message: MqttMessage = decode(&bytes).unwrap_or_else(|e| panic!("{file}: {e}"));
    let topic = message.topic();
    let mut payload = bytes.clone();
    payload.resize(MAX_PAYLOAD_BYTES, b' ');
    assert!(
        matches!(mqtt::receive(&topic, &payload), Ok(Received::Message(m)) if *m == message),
        "{file}: a payload of exactly the limit"
    );
    payload.push(b' ');
    assert!(
        matches!(
            mqtt::receive(&topic, &payload),
            Err(Rejection::Discard {
                reason: mqtt::DiscardReason::PayloadTooLarge,
                ..
            })
        ),
        "{file}: one byte over the limit"
    );
}

/// Sets one coordinate of the first hand to the binary32 negative zero.
fn with_negative_zero(frame: &HandFrame) -> HandFrame {
    let mut changed = frame.clone();
    let hand = changed.hands.first_mut().expect("the example has a hand");
    hand.joints[3][1] = -0.0;
    hand.joints[7][0] = 0.0;
    changed
}

fn zero_bits(frame: &HandFrame) -> (u32, u32) {
    let joints = &frame.hands[0].joints;
    (joints[3][1].to_bits(), joints[7][0].to_bits())
}

const NEGATIVE_THEN_POSITIVE_ZERO: (u32, u32) = (0x8000_0000, 0);

/// A negative zero is written `-0.0` by every encoder of this crate and comes back as the same
/// bits: state hashes are over bit patterns and a replay injects the frames of the log again.
#[test]
fn negative_zero_is_read_back_bit_for_bit() {
    // A hand frame on its own.
    let bytes = read_contract("examples/valid/hand-frame/one-right-hand-open.json");
    let frame: HandFrame = decode(&bytes).expect("valid example");
    let changed = with_negative_zero(&frame);
    let written = serde_json::to_string(&changed).expect("frame");
    assert_eq!(
        written.matches(",-0.0,").count(),
        1,
        "the encoder writes the sign: {written}"
    );
    let back: HandFrame = decode(written.as_bytes()).expect("what was written is read");
    assert_eq!(zero_bits(&back), NEGATIVE_THEN_POSITIVE_ZERO);
    assert_eq!(serde_json::to_string(&back).expect("frame"), written);
    // The integer spelling of a negative zero is the same number for a binary32 member.
    let other = written.replacen(",-0.0,", ",-0,", 1);
    let back: HandFrame = decode(other.as_bytes()).expect("`-0` in a coordinate");
    assert_eq!(zero_bits(&back), NEGATIVE_THEN_POSITIVE_ZERO);

    // The same frame inside a session-log record (`input_hands`), through the reader of the
    // log and through the second layer of the chain verifier.
    let line = read_contract("examples/valid/session-log-record/vector-2-input-hands.json");
    let line = serde_json::to_vec(&json_of(&line, "input_hands example")).expect("compact");
    let mut record = parse_record(&line).expect("valid example");
    let LogBody::InputHands(input) = &mut record.body else {
        panic!("vector-2-input-hands.json is not an input_hands record");
    };
    input.frame = with_negative_zero(&input.frame);
    let written = serde_json::to_string(&record).expect("record");
    assert_eq!(written.matches(",-0.0,").count(), 1, "{written}");
    assert!(record_conforms(record.seq, written.as_bytes()));
    let back = parse_record(written.as_bytes()).expect("what was written is read");
    let LogBody::InputHands(input) = &back.body else {
        panic!("the kind changed");
    };
    assert_eq!(zero_bits(&input.frame), NEGATIVE_THEN_POSITIVE_ZERO);
    assert_eq!(serde_json::to_string(&back).expect("record"), written);

    // An integer member written as a negative zero is still the integer 0 (JSON Schema reads
    // it so); the record conforms and its other members are read.
    let mut document = json_of(written.as_bytes(), "record");
    document["data"]["tick"] = Value::from(0);
    let text = serde_json::to_string(&document).expect("record");
    let needle = "\"tick\":0";
    assert_eq!(text.matches(needle).count(), 1, "{text}");
    let negative_tick = text.replacen(needle, "\"tick\":-0.0", 1);
    let back = parse_record(negative_tick.as_bytes()).expect("`-0.0` is the integer 0");
    let LogBody::InputHands(input) = &back.body else {
        panic!("the kind changed");
    };
    assert_eq!(input.tick, 0);
    // `seq` and `t_ns` keep their own rule: `-0` is an integer literal, `-0.0` is not.
    assert!(parse_record(text.replacen("\"seq\":2", "\"seq\":2.0", 1).as_bytes()).is_err());
}
