//! Shared vectors of the contract: `crc16-ccitt-false.json`, `cobs.json`,
//! `pedal-frames.json`. Every valid frame decodes to its fields and re-encodes byte for byte;
//! every invalid one is rejected for the expected reason and counted in the expected
//! counter; every stream produces the expected list; `seq` tracking and `uptime_ms`
//! differences match.

mod common;

use common::*;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use serde_json::Value;
use starkpel_core::peripheral::{PeripheralCounters, PeripheralInputs, PeripheralSource};
use starkpel_core::time::MonoNs;
use starkpel_hid::cobs::{self, CobsError};
use starkpel_hid::crc16::{crc16, CHECK};
use starkpel_hid::frame::{
    led_code, uptime_elapsed_ms, FrameError, FrameType, HostFrame, HostMessage, NodeFrame,
    NodeMessage, RejectReason, MAX_ENCODED_LEN,
};
use starkpel_hid::link::{LinkConfig, LinkOutput, PeripheralLink};
use starkpel_hid::stream::StreamDecoder;

fn counter(c: &PeripheralCounters, name: &str) -> u64 {
    match name {
        "frames_ok" => c.frames_ok,
        "cobs_errors" => c.cobs_errors,
        "length_errors" => c.length_errors,
        "crc_errors" => c.crc_errors,
        "version_errors" => c.version_errors,
        "type_errors" => c.type_errors,
        "field_errors" => c.field_errors,
        "frames_lost" => c.frames_lost,
        "seq_anomalies" => c.seq_anomalies,
        "link_losses" => c.link_losses,
        other => panic!("unknown counter {other}"),
    }
}

const REJECT_COUNTERS: [&str; 6] = [
    "cobs_errors",
    "length_errors",
    "crc_errors",
    "version_errors",
    "type_errors",
    "field_errors",
];

fn open_link() -> (PeripheralLink, LinkOutput) {
    let mut link = PeripheralLink::new(LinkConfig::new(PeripheralSource::Serial)).unwrap();
    let mut out = LinkOutput::new();
    link.open(MonoNs::ZERO, &mut out);
    out.clear();
    (link, out)
}

#[test]
fn crc16_vectors() {
    let v = vectors("crc16-ccitt-false.json");
    let alg = &v["algorithm"];
    assert_eq!(str_of(alg, "poly"), "0x1021");
    assert_eq!(str_of(alg, "init"), "0xFFFF");
    assert_eq!(str_of(alg, "check"), format!("0x{CHECK:04X}"));
    assert_eq!(crc16(str_of(alg, "check_input_ascii").as_bytes()), CHECK);
    let cases = v["vectors"].as_array().unwrap();
    assert!(cases.len() >= 19);
    for case in cases {
        let input = hex(&case["input_hex"]);
        assert_eq!(input.len() as u64, u64_of(case, "length"));
        let crc = crc16(&input);
        assert_eq!(u64::from(crc), u64_of(case, "crc"), "{}", case["name"]);
        assert_eq!(format!("{crc:04x}"), str_of(case, "crc_hex"));
        assert_eq!(crc.to_le_bytes().to_vec(), hex(&case["crc_le_bytes_hex"]));
    }
}

#[test]
fn cobs_vectors() {
    let v = vectors("cobs.json");
    let cases = v["vectors"].as_array().unwrap();
    assert!(cases.len() >= 27);
    for case in cases {
        let name = str_of(case, "name");
        let decoded = hex(&case["decoded_hex"]);
        let encoded = hex(&case["encoded_hex"]);
        assert_eq!(
            decoded.len() as u64,
            u64_of(case, "decoded_length"),
            "{name}"
        );
        assert_eq!(cobs::encode_to_vec(&decoded), encoded, "encode {name}");
        assert_eq!(
            cobs::decode_to_vec(&encoded).unwrap(),
            decoded,
            "decode {name}"
        );
        let mut framed = encoded.clone();
        framed.push(0);
        assert_eq!(framed, hex(&case["framed_hex"]), "{name}");
        // Exact-size buffers are enough, without allocation.
        let mut out = vec![0u8; encoded.len()];
        assert_eq!(cobs::encode(&decoded, &mut out), Ok(encoded.len()));
        let mut out = vec![0u8; decoded.len()];
        assert_eq!(cobs::decode(&encoded, &mut out), Ok(decoded.len()));
    }
    for case in v["decode_also_accepts"].as_array().unwrap() {
        let encoded = hex(&case["encoded_hex"]);
        let decoded = hex(&case["decoded_hex"]);
        assert_eq!(
            cobs::decode_to_vec(&encoded).unwrap(),
            decoded,
            "{}",
            case["name"]
        );
        assert_ne!(
            cobs::encode_to_vec(&decoded),
            encoded,
            "the encoder must not produce the non-canonical form"
        );
    }
    let errors = v["decode_errors"].as_array().unwrap();
    assert_eq!(errors.len(), 8);
    for case in errors {
        let got = cobs::decode_to_vec(&hex(&case["encoded_hex"])).unwrap_err();
        assert_eq!(got.id(), str_of(case, "error"), "{}", case["name"]);
        assert!(!matches!(got, CobsError::OutputTooSmall { .. }));
    }
}

#[test]
fn protocol_table_matches_the_vectors() {
    let v = vectors("pedal-frames.json");
    let p = &v["protocol"];
    assert_eq!(u64_of(p, "proto_version"), 1);
    assert_eq!(u64_of(p, "max_encoded_frame"), MAX_ENCODED_LEN as u64);
    let types = p["frame_types"].as_object().unwrap();
    assert_eq!(types.len(), FrameType::ALL.len());
    for t in FrameType::ALL {
        let entry = &types[t.name()];
        assert_eq!(u64_of(entry, "code"), u64::from(t.code()));
        assert_eq!(u64_of(entry, "payload_length"), t.payload_len() as u64);
        assert_eq!(u64_of(entry, "raw_length"), t.raw_len() as u64);
    }
    let order: Vec<&str> = p["check_order"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    let ours: Vec<&str> = RejectReason::ALL.iter().map(|r| r.as_str()).collect();
    assert_eq!(order, ours);
    for r in RejectReason::ALL {
        assert_eq!(
            p["reject_counter"][r.as_str()].as_str(),
            Some(r.counter_name())
        );
    }
}

fn check_node_fields(frame: &NodeFrame, f: &Value) {
    match frame.message {
        NodeMessage::Status(s) => {
            assert_eq!(u64::from(s.uptime_ms), u64_of(f, "uptime_ms"));
            assert_eq!(s.inputs.bits(), u8_of(f, "inputs"));
            assert_eq!(s.inputs.clutch_pressed(), bool_of(f, "clutch_pressed"));
            assert_eq!(s.inputs.stop_asserted(), bool_of(f, "stop_asserted"));
            assert_eq!(s.inputs.aux_pressed(), bool_of(f, "aux_pressed"));
            assert_eq!(s.flags.bits(), u8_of(f, "flags"));
            assert_eq!(s.flags.watchdog_reset(), bool_of(f, "watchdog_reset"));
            assert_eq!(s.flags.host_timeout(), bool_of(f, "host_timeout"));
            assert_eq!(led_code(s.led_state), u8_of(f, "led_state"));
            assert_eq!(s.led_state.as_str(), str_of(f, "led_state_name"));
            assert_eq!(u8_of(f, "reserved"), 0);
        }
        NodeMessage::Event(e) => {
            assert_eq!(u64::from(e.uptime_ms), u64_of(f, "uptime_ms"));
            assert_eq!(e.code.code(), u8_of(f, "event_code"));
            assert_eq!(e.code.name(), str_of(f, "event_name"));
            assert_eq!(e.inputs.bits(), u8_of(f, "inputs"));
            assert_eq!(e.inputs.clutch_pressed(), bool_of(f, "clutch_pressed"));
            assert_eq!(e.inputs.stop_asserted(), bool_of(f, "stop_asserted"));
            assert_eq!(e.inputs.aux_pressed(), bool_of(f, "aux_pressed"));
            assert_eq!(e.flags.bits(), u8_of(f, "flags"));
            assert_eq!(e.flags.watchdog_reset(), bool_of(f, "watchdog_reset"));
            assert_eq!(e.flags.host_timeout(), bool_of(f, "host_timeout"));
            assert_eq!(u8_of(f, "reserved"), 0);
        }
        NodeMessage::Hello(h) => {
            assert_eq!(h.fw_major, u8_of(f, "fw_major"));
            assert_eq!(h.fw_minor, u8_of(f, "fw_minor"));
            assert_eq!(h.fw_patch, u8_of(f, "fw_patch"));
            assert_eq!(h.hw_rev, u8_of(f, "hw_rev"));
            assert_eq!(u64::from(h.device_serial), u64_of(f, "device_serial"));
        }
    }
}

#[test]
fn valid_frames_decode_to_their_fields_and_reencode_byte_for_byte() {
    let v = vectors("pedal-frames.json");
    let cases = v["valid"].as_array().unwrap();
    assert_eq!(cases.len(), 35);
    let (mut node_cases, mut host_cases) = (0, 0);
    for case in cases {
        let name = str_of(case, "name");
        let raw = hex(&case["raw_hex"]);
        let wire = hex(&case["wire_hex"]);
        assert_eq!(raw.len() as u64, u64_of(case, "raw_length"), "{name}");
        assert_eq!(
            raw[4..raw.len() - 2],
            hex(&case["payload_hex"])[..],
            "{name}"
        );
        assert_eq!(
            u64::from(u16::from_le_bytes([raw[raw.len() - 2], raw[raw.len() - 1]])),
            u64_of(case, "crc"),
            "{name}"
        );
        assert_eq!(u64::from(raw[1]), u64_of(case, "frame_type"), "{name}");
        match str_of(case, "direction") {
            "node_to_host" => {
                node_cases += 1;
                let built = node_frame_from_fields(case);
                assert_eq!(built.encode_raw().as_bytes(), &raw[..], "raw {name}");
                assert_eq!(built.encode_wire().as_bytes(), &wire[..], "wire {name}");
                let mut d = StreamDecoder::<NodeMessage>::new();
                let got: Vec<_> = d.feed(&wire).collect();
                assert_eq!(got, vec![Ok(built)], "{name}");
                assert_eq!(NodeFrame::decode_raw(&raw), Ok(built), "{name}");
                check_node_fields(&built, &case["fields"]);
                // The node does not accept it.
                let mut d = StreamDecoder::<HostMessage>::new();
                let got: Vec<_> = d.feed(&wire).map(|r| r.map_err(|e| e.reason())).collect();
                assert_eq!(got, vec![Err(RejectReason::UnknownType)], "{name}");
            }
            "host_to_node" => {
                host_cases += 1;
                let built = host_frame_from_fields(case);
                assert_eq!(built.encode_raw().as_bytes(), &raw[..], "raw {name}");
                assert_eq!(built.encode_wire().as_bytes(), &wire[..], "wire {name}");
                let mut d = StreamDecoder::<HostMessage>::new();
                let got: Vec<_> = d.feed(&wire).collect();
                assert_eq!(got, vec![Ok(built)], "{name}");
                assert_eq!(HostFrame::decode_raw(&raw), Ok(built), "{name}");
                if let HostMessage::HostHeartbeat(state) = built.message {
                    assert_eq!(state.code(), u8_of(&case["fields"], "host_state"));
                    assert_eq!(state.name(), str_of(&case["fields"], "host_state_name"));
                }
            }
            other => panic!("{name}: direction {other}"),
        }
    }
    assert_eq!((node_cases, host_cases), (29, 6));
}

fn reject_of<M: starkpel_hid::frame::Message>(wire: &[u8]) -> Vec<Result<(), FrameError>> {
    let mut d = StreamDecoder::<M>::new();
    d.feed(wire).map(|r| r.map(|_| ())).collect()
}

#[test]
fn invalid_frames_are_rejected_for_the_expected_reason_and_counted() {
    let v = vectors("pedal-frames.json");
    let cases = v["invalid"].as_array().unwrap();
    assert_eq!(cases.len(), 32);
    let mut seen_reasons = std::collections::BTreeSet::new();
    for case in cases {
        let name = str_of(case, "name");
        let wire = hex(&case["wire_hex"]);
        let expected = str_of(case, "expected_reject");
        let counter_name = str_of(case, "counter");
        seen_reasons.insert(expected.to_owned());
        assert_eq!(
            wire.last(),
            Some(&0),
            "{name}: wire bytes end with the delimiter"
        );
        if let Some(decoded) = case.get("decoded_hex").filter(|d| !d.is_null()) {
            let body = &wire[..wire.len() - 1];
            assert_eq!(cobs::decode_to_vec(body).unwrap(), hex(decoded), "{name}");
        }
        let results = match str_of(case, "receiver") {
            "host" => reject_of::<NodeMessage>(&wire),
            "node" => reject_of::<HostMessage>(&wire),
            other => panic!("{name}: receiver {other}"),
        };
        assert_eq!(results.len(), 1, "{name}: {results:?}");
        let err = results[0].unwrap_err();
        assert_eq!(err.reason().as_str(), expected, "{name}: {err}");
        assert_eq!(err.reason().counter_name(), counter_name, "{name}");

        if str_of(case, "receiver") == "host" {
            // Through the link: only the named counter moves, nothing else changes.
            let (mut link, mut out) = open_link();
            let state = link.step(MonoNs::from_millis(1), &wire, &mut out);
            for c in REJECT_COUNTERS {
                let want = u64::from(c == counter_name);
                assert_eq!(counter(&state.counters, c), want, "{name}: {c}");
            }
            assert_eq!(state.counters.frames_ok, 0, "{name}");
            assert_eq!(state.inputs(), PeripheralInputs::DISCONNECTED, "{name}");
            assert_eq!(state.last_seq, None, "{name}");
        }
    }
    let all: std::collections::BTreeSet<String> = RejectReason::ALL
        .iter()
        .map(|r| r.as_str().to_owned())
        .collect();
    assert_eq!(seen_reasons, all, "the vectors cover every reason");
}

/// Results of a stream as the vectors write them.
fn describe(
    results: Vec<Result<NodeFrame, FrameError>>,
    names: &[(String, NodeFrame)],
) -> Vec<String> {
    results
        .into_iter()
        .map(|r| match r {
            Ok(f) => {
                let name = names
                    .iter()
                    .find(|(_, g)| *g == f)
                    .map_or_else(|| format!("{f:?}"), |(n, _)| n.clone());
                format!("frame:{name}")
            }
            Err(e) => format!("reject:{}", e.reason().as_str()),
        })
        .collect()
}

#[test]
fn streams_give_the_expected_frames_and_rejects_however_they_are_cut() {
    let v = vectors("pedal-frames.json");
    let valid: Vec<(String, NodeFrame)> = v["valid"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| str_of(c, "direction") == "node_to_host")
        .map(|c| (str_of(c, "name").to_owned(), node_frame_from_fields(c)))
        .collect();
    let host_valid: Vec<(String, HostFrame)> = v["valid"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| str_of(c, "direction") == "host_to_node")
        .map(|c| (str_of(c, "name").to_owned(), host_frame_from_fields(c)))
        .collect();
    let mut rng = ChaCha8Rng::seed_from_u64(0x5354_524D);
    let streams = v["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 10);
    for case in streams {
        let name = str_of(case, "name");
        let bytes = hex(&case["bytes_hex"]);
        let expected: Vec<String> = case["expected"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| match str_of(e, "result") {
                "frame" => format!("frame:{}", str_of(e, "name")),
                "reject" => format!("reject:{}", str_of(e, "reason")),
                other => panic!("{name}: result {other}"),
            })
            .collect();
        // Whole, byte by byte, and in 50 random cuttings.
        let mut cuttings: Vec<Vec<usize>> = vec![vec![bytes.len()], vec![1; bytes.len()]];
        for _ in 0..50 {
            let mut sizes = Vec::new();
            let mut left = bytes.len();
            while left > 0 {
                let n = rng.gen_range(1..=left.min(20));
                sizes.push(n);
                left -= n;
            }
            cuttings.push(sizes);
        }
        for sizes in cuttings {
            match str_of(case, "receiver") {
                "host" => {
                    let mut d = StreamDecoder::<NodeMessage>::new();
                    let mut results = Vec::new();
                    let mut at = 0;
                    for n in sizes {
                        results.extend(d.feed(&bytes[at..at + n]));
                        at += n;
                    }
                    assert_eq!(describe(results, &valid), expected, "{name}");
                }
                "node" => {
                    let mut d = StreamDecoder::<HostMessage>::new();
                    let mut results = Vec::new();
                    let mut at = 0;
                    for n in sizes {
                        results.extend(d.feed(&bytes[at..at + n]));
                        at += n;
                    }
                    let got: Vec<String> = results
                        .into_iter()
                        .map(|r| match r {
                            Ok(f) => format!(
                                "frame:{}",
                                host_valid.iter().find(|(_, g)| *g == f).unwrap().0
                            ),
                            Err(e) => format!("reject:{}", e.reason().as_str()),
                        })
                        .collect();
                    assert_eq!(got, expected, "{name}");
                }
                other => panic!("{name}: receiver {other}"),
            }
        }
    }
}

#[test]
fn seq_tracking_cases() {
    let v = vectors("pedal-frames.json");
    let cases = v["seq_tracking"].as_array().unwrap();
    assert_eq!(cases.len(), 13);
    for case in cases {
        let name = str_of(case, "name");
        let (mut link, mut out) = open_link();
        let mut bytes = Vec::new();
        for (i, f) in case["frames"].as_array().unwrap().iter().enumerate() {
            let seq = u16::try_from(u64_of(f, "seq")).unwrap();
            let message = match str_of(f, "frame_type_name") {
                "STATUS" => status(i as u32 * 20, IDLE),
                "EVENT" => event(
                    i as u32 * 20,
                    starkpel_hid::frame::EventCode::ClutchUp,
                    IDLE,
                ),
                "HELLO" => hello(),
                other => panic!("{name}: {other}"),
            };
            bytes.extend(wire(seq, message));
        }
        let state = link.step(MonoNs::from_millis(1), &bytes, &mut out);
        assert_eq!(
            state.counters.frames_lost,
            u64_of(case, "expected_frames_lost"),
            "{name}"
        );
        assert_eq!(
            state.counters.seq_anomalies,
            u64_of(case, "expected_seq_anomalies"),
            "{name}"
        );
        assert_eq!(
            state.counters.frames_ok,
            case["frames"].as_array().unwrap().len() as u64,
            "{name}: every frame is processed"
        );
        let last = case["frames"].as_array().unwrap().last().unwrap();
        assert_eq!(
            state.last_seq.map(u64::from),
            Some(u64_of(last, "seq")),
            "{name}"
        );
    }
}

#[test]
fn uptime_elapsed_cases() {
    let v = vectors("pedal-frames.json");
    let cases = v["uptime_elapsed"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for case in cases {
        let prev = u32::try_from(u64_of(case, "previous_uptime_ms")).unwrap();
        let cur = u32::try_from(u64_of(case, "current_uptime_ms")).unwrap();
        assert_eq!(
            u64::from(uptime_elapsed_ms(prev, cur)),
            u64_of(case, "expected_elapsed_ms"),
            "{}",
            case["name"]
        );
    }
}
