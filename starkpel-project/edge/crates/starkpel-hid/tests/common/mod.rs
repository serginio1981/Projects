//! Helpers shared by the integration tests: contract vectors and frame builders.
#![allow(dead_code)]

use serde_json::Value;
use starkpel_core::peripheral::{LedState, PeripheralFirmware};
use starkpel_hid::frame::{
    led_from_code, Event, EventCode, Flags, HostFrame, HostMessage, HostState, Inputs, NodeFrame,
    NodeMessage, Status,
};

/// Reads `contracts/vectors/<file>`. A missing file fails the test with its path.
pub fn vectors(file: &str) -> Value {
    let path = format!(
        "{}/../../../contracts/vectors/{file}",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Bytes of a hex string of the vectors.
pub fn hex(s: &Value) -> Vec<u8> {
    let s = s
        .as_str()
        .unwrap_or_else(|| panic!("not a hex string: {s}"));
    hex::decode(s).unwrap_or_else(|e| panic!("{s}: {e}"))
}

pub fn u64_of(v: &Value, key: &str) -> u64 {
    v[key]
        .as_u64()
        .unwrap_or_else(|| panic!("missing integer {key} in {v}"))
}

pub fn u8_of(v: &Value, key: &str) -> u8 {
    u8::try_from(u64_of(v, key)).unwrap()
}

pub fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key]
        .as_str()
        .unwrap_or_else(|| panic!("missing string {key} in {v}"))
}

pub fn bool_of(v: &Value, key: &str) -> bool {
    v[key]
        .as_bool()
        .unwrap_or_else(|| panic!("missing boolean {key} in {v}"))
}

/// The frame a `valid` vector describes, built from its `fields` (not from its bytes).
pub fn node_frame_from_fields(v: &Value) -> NodeFrame {
    let seq = u16::try_from(u64_of(v, "seq")).unwrap();
    let f = &v["fields"];
    let message = match str_of(v, "frame_type_name") {
        "STATUS" => NodeMessage::Status(Status {
            uptime_ms: u32::try_from(u64_of(f, "uptime_ms")).unwrap(),
            inputs: Inputs::from_bits(u8_of(f, "inputs")).unwrap(),
            flags: Flags::from_bits(u8_of(f, "flags")).unwrap(),
            led_state: led_from_code(u8_of(f, "led_state")).unwrap(),
        }),
        "EVENT" => NodeMessage::Event(Event {
            uptime_ms: u32::try_from(u64_of(f, "uptime_ms")).unwrap(),
            code: EventCode::from_code(u8_of(f, "event_code")).unwrap(),
            inputs: Inputs::from_bits(u8_of(f, "inputs")).unwrap(),
            flags: Flags::from_bits(u8_of(f, "flags")).unwrap(),
        }),
        "HELLO" => NodeMessage::Hello(PeripheralFirmware {
            fw_major: u8_of(f, "fw_major"),
            fw_minor: u8_of(f, "fw_minor"),
            fw_patch: u8_of(f, "fw_patch"),
            hw_rev: u8_of(f, "hw_rev"),
            device_serial: u32::try_from(u64_of(f, "device_serial")).unwrap(),
        }),
        other => panic!("not a node-to-host type: {other}"),
    };
    NodeFrame::new(seq, message)
}

/// The frame a host-to-node `valid` vector describes, built from its `fields`.
pub fn host_frame_from_fields(v: &Value) -> HostFrame {
    let seq = u16::try_from(u64_of(v, "seq")).unwrap();
    let f = &v["fields"];
    let message = match str_of(v, "frame_type_name") {
        "HOST_HEARTBEAT" => {
            HostMessage::HostHeartbeat(HostState::from_code(u8_of(f, "host_state")).unwrap())
        }
        "HELLO_REQ" => HostMessage::HelloReq,
        other => panic!("not a host-to-node type: {other}"),
    };
    HostFrame::new(seq, message)
}

/// Wire bytes of a node frame.
pub fn wire(seq: u16, message: NodeMessage) -> Vec<u8> {
    NodeFrame::new(seq, message)
        .encode_wire()
        .as_bytes()
        .to_vec()
}

pub fn status(uptime_ms: u32, inputs: Inputs) -> NodeMessage {
    NodeMessage::Status(Status {
        uptime_ms,
        inputs,
        flags: Flags::default(),
        led_state: if inputs.stop_asserted() {
            LedState::StoppedOrFault
        } else {
            LedState::Idle
        },
    })
}

pub fn event(uptime_ms: u32, code: EventCode, inputs: Inputs) -> NodeMessage {
    NodeMessage::Event(Event {
        uptime_ms,
        code,
        inputs,
        flags: Flags::default(),
    })
}

pub fn hello() -> NodeMessage {
    NodeMessage::Hello(PeripheralFirmware {
        fw_major: 1,
        fw_minor: 2,
        fw_patch: 3,
        hw_rev: 4,
        device_serial: 0xDEAD_BEEF,
    })
}

/// Inputs with only the stop released and nothing pressed.
pub const IDLE: Inputs = Inputs::new(false, false, false);
/// Clutch held, stop released.
pub const CLUTCH: Inputs = Inputs::new(true, false, false);
/// Stop asserted.
pub const STOP: Inputs = Inputs::new(false, true, false);
