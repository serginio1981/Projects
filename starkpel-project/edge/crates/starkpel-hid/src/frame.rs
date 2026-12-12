//! Frames of the peripheral serial protocol v1 (`contracts/specs/pedal-protocol.md`,
//! sections 2, 4 and 5): types in both directions, encoding, and decoding with the receive
//! checks in the order of the specification.
//!
//! Raw frame (before COBS), multi-byte fields little-endian:
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 1 | `proto_version` = 0x01 |
//! | 1 | 1 | `frame_type` |
//! | 2 | 2 | `seq` |
//! | 4 | N | payload (fixed size per type) |
//! | 4+N | 2 | `crc16` over bytes 0..4+N |
//!
//! Nothing here allocates: encoded frames live in small fixed arrays ([`RawFrame`],
//! [`WireFrame`]).

use std::fmt;

use starkpel_core::common::SupervisorState;
use starkpel_core::peripheral::{LedState, PeripheralFirmware, PeripheralFlags, PeripheralInputs};
use thiserror::Error;

use crate::cobs::{self, CobsError};
use crate::crc16::crc16;

/// `proto_version` of this protocol.
pub const PROTO_VERSION: u8 = 0x01;
/// Bytes before the payload: version, type, `seq`.
pub const HEADER_LEN: usize = 4;
/// Bytes of the trailing CRC.
pub const CRC_LEN: usize = 2;
/// Shortest raw frame (header and CRC, no payload).
pub const MIN_RAW_LEN: usize = HEADER_LEN + CRC_LEN;
/// Largest payload of any v1 frame type.
pub const MAX_PAYLOAD_LEN: usize = 8;
/// Largest raw frame of v1.
pub const MAX_RAW_LEN: usize = HEADER_LEN + MAX_PAYLOAD_LEN + CRC_LEN;
/// Largest frame on the wire: COBS adds one byte below 254 bytes, plus the delimiter.
pub const MAX_WIRE_LEN: usize = MAX_RAW_LEN + 2;
/// Receive limit: at most this many bytes between two delimiters (section 3.3).
pub const MAX_ENCODED_LEN: usize = 32;
/// Frame delimiter on the wire.
pub const DELIMITER: u8 = 0x00;

/// Frame types of v1 (section 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameType {
    /// `0x01`, node to host, every 20 ms.
    Status,
    /// `0x02`, node to host, on every input change.
    Event,
    /// `0x03`, node to host, at boot and on `HELLO_REQ`.
    Hello,
    /// `0x10`, host to node, at least 5 Hz.
    HostHeartbeat,
    /// `0x11`, host to node.
    HelloReq,
}

impl FrameType {
    /// Every type, in code order.
    pub const ALL: [FrameType; 5] = [
        FrameType::Status,
        FrameType::Event,
        FrameType::Hello,
        FrameType::HostHeartbeat,
        FrameType::HelloReq,
    ];

    /// The `frame_type` byte.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            FrameType::Status => 0x01,
            FrameType::Event => 0x02,
            FrameType::Hello => 0x03,
            FrameType::HostHeartbeat => 0x10,
            FrameType::HelloReq => 0x11,
        }
    }

    /// The type with this code, if v1 defines one.
    #[must_use]
    pub const fn from_code(code: u8) -> Option<FrameType> {
        match code {
            0x01 => Some(FrameType::Status),
            0x02 => Some(FrameType::Event),
            0x03 => Some(FrameType::Hello),
            0x10 => Some(FrameType::HostHeartbeat),
            0x11 => Some(FrameType::HelloReq),
            _ => None,
        }
    }

    /// Fixed payload size of the type.
    #[must_use]
    pub const fn payload_len(self) -> usize {
        match self {
            FrameType::Status | FrameType::Event | FrameType::Hello => 8,
            FrameType::HostHeartbeat => 2,
            FrameType::HelloReq => 0,
        }
    }

    /// Raw frame size of the type (header, payload and CRC).
    #[must_use]
    pub const fn raw_len(self) -> usize {
        MIN_RAW_LEN + self.payload_len()
    }

    /// Name used by the specification and the vectors (`STATUS`, `HELLO_REQ`…).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            FrameType::Status => "STATUS",
            FrameType::Event => "EVENT",
            FrameType::Hello => "HELLO",
            FrameType::HostHeartbeat => "HOST_HEARTBEAT",
            FrameType::HelloReq => "HELLO_REQ",
        }
    }

    /// Which side receives frames of this type.
    #[must_use]
    pub const fn receiver(self) -> Receiver {
        match self {
            FrameType::Status | FrameType::Event | FrameType::Hello => Receiver::Host,
            FrameType::HostHeartbeat | FrameType::HelloReq => Receiver::Node,
        }
    }
}

/// The two ends of the link, as receivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Receiver {
    /// The edge equipment (accepts `0x01`..`0x03`).
    Host,
    /// The peripheral node (accepts `0x10`..`0x11`).
    Node,
}

/// `inputs` byte (section 4.6): debounced levels after the node's fail-safe rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Inputs(u8);

impl Inputs {
    /// Bit 0: clutch pedal held down.
    pub const CLUTCH_PRESSED: u8 = 0x01;
    /// Bit 1: stop asserted (stop loop open).
    pub const STOP_ASSERTED: u8 = 0x02;
    /// Bit 2: auxiliary pedal held down.
    pub const AUX_PRESSED: u8 = 0x04;
    /// Bits that v1 defines; the rest must be 0.
    pub const MASK: u8 = 0x07;

    /// Builds the byte from the three levels.
    #[must_use]
    pub const fn new(clutch_pressed: bool, stop_asserted: bool, aux_pressed: bool) -> Self {
        let mut bits = 0;
        if clutch_pressed {
            bits |= Self::CLUTCH_PRESSED;
        }
        if stop_asserted {
            bits |= Self::STOP_ASSERTED;
        }
        if aux_pressed {
            bits |= Self::AUX_PRESSED;
        }
        Inputs(bits)
    }

    /// The byte, if no reserved bit is set.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Option<Self> {
        if bits & !Self::MASK == 0 {
            Some(Inputs(bits))
        } else {
            None
        }
    }

    /// The raw byte.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Clutch pedal held down.
    #[must_use]
    pub const fn clutch_pressed(self) -> bool {
        self.0 & Self::CLUTCH_PRESSED != 0
    }

    /// Stop asserted.
    #[must_use]
    pub const fn stop_asserted(self) -> bool {
        self.0 & Self::STOP_ASSERTED != 0
    }

    /// Auxiliary pedal held down.
    #[must_use]
    pub const fn aux_pressed(self) -> bool {
        self.0 & Self::AUX_PRESSED != 0
    }

    /// The levels as the runtime consumes them, with the link alive.
    #[must_use]
    pub const fn connected(self) -> PeripheralInputs {
        PeripheralInputs {
            connected: true,
            clutch_pressed: self.clutch_pressed(),
            stop_asserted: self.stop_asserted(),
            aux_pressed: self.aux_pressed(),
        }
    }
}

/// `flags` byte (section 4.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Flags(u8);

impl Flags {
    /// Bit 0: the last reset of the node was caused by its watchdog.
    pub const WATCHDOG_RESET: u8 = 0x01;
    /// Bit 1: the node has not heard a valid `HOST_HEARTBEAT` for 500 ms or more.
    pub const HOST_TIMEOUT: u8 = 0x02;
    /// Bits that v1 defines; the rest must be 0.
    pub const MASK: u8 = 0x03;

    /// Builds the byte from the two flags.
    #[must_use]
    pub const fn new(watchdog_reset: bool, host_timeout: bool) -> Self {
        let mut bits = 0;
        if watchdog_reset {
            bits |= Self::WATCHDOG_RESET;
        }
        if host_timeout {
            bits |= Self::HOST_TIMEOUT;
        }
        Flags(bits)
    }

    /// The byte, if no reserved bit is set.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Option<Self> {
        if bits & !Self::MASK == 0 {
            Some(Flags(bits))
        } else {
            None
        }
    }

    /// The raw byte.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// The last reset of the node was caused by its watchdog.
    #[must_use]
    pub const fn watchdog_reset(self) -> bool {
        self.0 & Self::WATCHDOG_RESET != 0
    }

    /// The node stopped hearing the host.
    #[must_use]
    pub const fn host_timeout(self) -> bool {
        self.0 & Self::HOST_TIMEOUT != 0
    }

    /// The flags in the shape of `peripheral-state.flags`.
    #[must_use]
    pub const fn to_peripheral(self) -> PeripheralFlags {
        PeripheralFlags {
            watchdog_reset: self.watchdog_reset(),
            host_timeout: self.host_timeout(),
        }
    }
}

/// Code of an indicator state on the wire (`led_state`, 0..3).
#[must_use]
pub const fn led_code(led: LedState) -> u8 {
    match led {
        LedState::Off => 0,
        LedState::Idle => 1,
        LedState::Engaged => 2,
        LedState::StoppedOrFault => 3,
    }
}

/// Indicator state for a wire code, if it is in range.
#[must_use]
pub const fn led_from_code(code: u8) -> Option<LedState> {
    match code {
        0 => Some(LedState::Off),
        1 => Some(LedState::Idle),
        2 => Some(LedState::Engaged),
        3 => Some(LedState::StoppedOrFault),
        _ => None,
    }
}

/// `event_code` (section 4.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventCode {
    /// The clutch went down.
    ClutchDown,
    /// The clutch went up.
    ClutchUp,
    /// The stop became asserted.
    StopAsserted,
    /// The stop was released.
    StopReleased,
    /// The auxiliary pedal went down.
    AuxDown,
    /// The auxiliary pedal went up.
    AuxUp,
    /// The node booted.
    Boot,
}

impl EventCode {
    /// The byte on the wire.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            EventCode::ClutchDown => 0x01,
            EventCode::ClutchUp => 0x02,
            EventCode::StopAsserted => 0x03,
            EventCode::StopReleased => 0x04,
            EventCode::AuxDown => 0x05,
            EventCode::AuxUp => 0x06,
            EventCode::Boot => 0x07,
        }
    }

    /// The event with this code, if it is in range.
    #[must_use]
    pub const fn from_code(code: u8) -> Option<EventCode> {
        match code {
            0x01 => Some(EventCode::ClutchDown),
            0x02 => Some(EventCode::ClutchUp),
            0x03 => Some(EventCode::StopAsserted),
            0x04 => Some(EventCode::StopReleased),
            0x05 => Some(EventCode::AuxDown),
            0x06 => Some(EventCode::AuxUp),
            0x07 => Some(EventCode::Boot),
            _ => None,
        }
    }

    /// Name used by the specification and the vectors.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            EventCode::ClutchDown => "clutch_down",
            EventCode::ClutchUp => "clutch_up",
            EventCode::StopAsserted => "stop_asserted",
            EventCode::StopReleased => "stop_released",
            EventCode::AuxDown => "aux_down",
            EventCode::AuxUp => "aux_up",
            EventCode::Boot => "boot",
        }
    }
}

/// `host_state` of `HOST_HEARTBEAT` (section 4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HostState {
    /// No session.
    #[default]
    Idle,
    /// A session is running.
    SessionActive,
    /// The session is paused or stopped.
    Paused,
    /// The edge equipment is in fault.
    Fault,
}

impl HostState {
    /// The byte on the wire.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            HostState::Idle => 0,
            HostState::SessionActive => 1,
            HostState::Paused => 2,
            HostState::Fault => 3,
        }
    }

    /// The state with this code, if it is in range.
    #[must_use]
    pub const fn from_code(code: u8) -> Option<HostState> {
        match code {
            0 => Some(HostState::Idle),
            1 => Some(HostState::SessionActive),
            2 => Some(HostState::Paused),
            3 => Some(HostState::Fault),
            _ => None,
        }
    }

    /// Name used by the specification and the vectors.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            HostState::Idle => "idle",
            HostState::SessionActive => "session_active",
            HostState::Paused => "paused",
            HostState::Fault => "fault",
        }
    }

    /// What to announce to the node for a supervisor state (section 9.1 of the
    /// specification).
    #[must_use]
    pub const fn from_supervisor(state: SupervisorState) -> HostState {
        match state {
            SupervisorState::Idle | SupervisorState::Ready => HostState::Idle,
            SupervisorState::Active | SupervisorState::Degraded => HostState::SessionActive,
            SupervisorState::Paused | SupervisorState::Stopped => HostState::Paused,
            SupervisorState::Fault => HostState::Fault,
        }
    }
}

/// Payload of `STATUS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Status {
    /// Milliseconds since the node booted (wraps every 2^32 ms).
    pub uptime_ms: u32,
    /// Debounced inputs.
    pub inputs: Inputs,
    /// Node flags.
    pub flags: Flags,
    /// Indicator state.
    pub led_state: LedState,
}

/// Payload of `EVENT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Event {
    /// Instant of the change, milliseconds since the node booted.
    pub uptime_ms: u32,
    /// What changed.
    pub code: EventCode,
    /// Inputs after the event.
    pub inputs: Inputs,
    /// Node flags.
    pub flags: Flags,
}

/// Messages that travel from the node to the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeMessage {
    /// Periodic state.
    Status(Status),
    /// Input change or boot.
    Event(Event),
    /// Identity of the node (firmware version, hardware revision, serial number).
    Hello(PeripheralFirmware),
}

/// Messages that travel from the host to the node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostMessage {
    /// Liveness of the host and the state it announces.
    HostHeartbeat(HostState),
    /// Asks the node for a `HELLO`.
    HelloReq,
}

/// The two message directions. Implemented by [`NodeMessage`] and [`HostMessage`].
pub trait Message: Sized + Copy + fmt::Debug {
    /// The side that receives these messages; frames of the other direction are rejected as
    /// `unknown_type`.
    const RECEIVER: Receiver;

    /// Type of the frame that carries the message.
    fn frame_type(&self) -> FrameType;

    /// Writes the payload; `out` has exactly `self.frame_type().payload_len()` bytes.
    fn write_payload(&self, out: &mut [u8]);

    /// Reads a payload whose type and size were already checked (check 8 of section 5).
    ///
    /// # Errors
    /// [`FrameError::InvalidField`] for a reserved field that is not zero or an enumerated
    /// field out of range.
    fn read_payload(frame_type: FrameType, payload: &[u8]) -> Result<Self, FrameError>;
}

fn u32_at(p: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]])
}

fn invalid(field: &'static str, value: u8) -> FrameError {
    FrameError::InvalidField { field, value }
}

impl Message for NodeMessage {
    const RECEIVER: Receiver = Receiver::Host;

    fn frame_type(&self) -> FrameType {
        match self {
            NodeMessage::Status(_) => FrameType::Status,
            NodeMessage::Event(_) => FrameType::Event,
            NodeMessage::Hello(_) => FrameType::Hello,
        }
    }

    fn write_payload(&self, out: &mut [u8]) {
        match self {
            NodeMessage::Status(s) => {
                out[0..4].copy_from_slice(&s.uptime_ms.to_le_bytes());
                out[4] = s.inputs.bits();
                out[5] = s.flags.bits();
                out[6] = led_code(s.led_state);
                out[7] = 0;
            }
            NodeMessage::Event(e) => {
                out[0..4].copy_from_slice(&e.uptime_ms.to_le_bytes());
                out[4] = e.code.code();
                out[5] = e.inputs.bits();
                out[6] = e.flags.bits();
                out[7] = 0;
            }
            NodeMessage::Hello(h) => {
                out[0] = h.fw_major;
                out[1] = h.fw_minor;
                out[2] = h.fw_patch;
                out[3] = h.hw_rev;
                out[4..8].copy_from_slice(&h.device_serial.to_le_bytes());
            }
        }
    }

    fn read_payload(frame_type: FrameType, p: &[u8]) -> Result<Self, FrameError> {
        match frame_type {
            FrameType::Status => {
                // Fields in byte order, so that the first bad one is named.
                let inputs = Inputs::from_bits(p[4]).ok_or(invalid("inputs", p[4]))?;
                let flags = Flags::from_bits(p[5]).ok_or(invalid("flags", p[5]))?;
                let led_state = led_from_code(p[6]).ok_or(invalid("led_state", p[6]))?;
                if p[7] != 0 {
                    return Err(invalid("reserved", p[7]));
                }
                Ok(NodeMessage::Status(Status {
                    uptime_ms: u32_at(p, 0),
                    inputs,
                    flags,
                    led_state,
                }))
            }
            FrameType::Event => {
                let code = EventCode::from_code(p[4]).ok_or(invalid("event_code", p[4]))?;
                let inputs = Inputs::from_bits(p[5]).ok_or(invalid("inputs", p[5]))?;
                let flags = Flags::from_bits(p[6]).ok_or(invalid("flags", p[6]))?;
                if p[7] != 0 {
                    return Err(invalid("reserved", p[7]));
                }
                Ok(NodeMessage::Event(Event {
                    uptime_ms: u32_at(p, 0),
                    code,
                    inputs,
                    flags,
                }))
            }
            FrameType::Hello => Ok(NodeMessage::Hello(PeripheralFirmware {
                fw_major: p[0],
                fw_minor: p[1],
                fw_patch: p[2],
                hw_rev: p[3],
                device_serial: u32_at(p, 4),
            })),
            // `decode_raw` only calls this with a type this receiver accepts.
            FrameType::HostHeartbeat | FrameType::HelloReq => Err(FrameError::UnknownType {
                frame_type: frame_type.code(),
            }),
        }
    }
}

impl Message for HostMessage {
    const RECEIVER: Receiver = Receiver::Node;

    fn frame_type(&self) -> FrameType {
        match self {
            HostMessage::HostHeartbeat(_) => FrameType::HostHeartbeat,
            HostMessage::HelloReq => FrameType::HelloReq,
        }
    }

    fn write_payload(&self, out: &mut [u8]) {
        match self {
            HostMessage::HostHeartbeat(state) => {
                out[0] = state.code();
                out[1] = 0;
            }
            HostMessage::HelloReq => {}
        }
    }

    fn read_payload(frame_type: FrameType, p: &[u8]) -> Result<Self, FrameError> {
        match frame_type {
            FrameType::HostHeartbeat => {
                let state = HostState::from_code(p[0]).ok_or(invalid("host_state", p[0]))?;
                if p[1] != 0 {
                    return Err(invalid("reserved", p[1]));
                }
                Ok(HostMessage::HostHeartbeat(state))
            }
            FrameType::HelloReq => Ok(HostMessage::HelloReq),
            FrameType::Status | FrameType::Event | FrameType::Hello => {
                Err(FrameError::UnknownType {
                    frame_type: frame_type.code(),
                })
            }
        }
    }
}

/// A frame: the sender's sequence number and the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Frame<M> {
    /// Sender's counter, shared by every frame type of that sender (section 6).
    pub seq: u16,
    /// Content.
    pub message: M,
}

/// A frame from the node.
pub type NodeFrame = Frame<NodeMessage>;
/// A frame from the host.
pub type HostFrame = Frame<HostMessage>;

/// Reasons to reject a frame, without details, in the order the receiver checks them
/// (section 5). [`RejectReason::as_str`] is the identifier of the vectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RejectReason {
    /// More than 32 bytes between delimiters.
    Overflow,
    /// COBS decoding failed.
    CobsError,
    /// Fewer than 6 decoded bytes.
    TooShort,
    /// The computed CRC differs from the stored one.
    CrcMismatch,
    /// `proto_version` is not 0x01.
    UnknownVersion,
    /// `frame_type` not defined for this receiver.
    UnknownType,
    /// Payload size not the one of the type.
    BadLength,
    /// Reserved field not zero or enumerated field out of range.
    InvalidField,
}

impl RejectReason {
    /// Every reason, in check order.
    pub const ALL: [RejectReason; 8] = [
        RejectReason::Overflow,
        RejectReason::CobsError,
        RejectReason::TooShort,
        RejectReason::CrcMismatch,
        RejectReason::UnknownVersion,
        RejectReason::UnknownType,
        RejectReason::BadLength,
        RejectReason::InvalidField,
    ];

    /// Identifier of the specification and the vectors.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            RejectReason::Overflow => "overflow",
            RejectReason::CobsError => "cobs_error",
            RejectReason::TooShort => "too_short",
            RejectReason::CrcMismatch => "crc_mismatch",
            RejectReason::UnknownVersion => "unknown_version",
            RejectReason::UnknownType => "unknown_type",
            RejectReason::BadLength => "bad_length",
            RejectReason::InvalidField => "invalid_field",
        }
    }

    /// Member of `peripheral-state.counters` that counts this reason.
    #[must_use]
    pub const fn counter_name(self) -> &'static str {
        match self {
            RejectReason::Overflow | RejectReason::TooShort | RejectReason::BadLength => {
                "length_errors"
            }
            RejectReason::CobsError => "cobs_errors",
            RejectReason::CrcMismatch => "crc_errors",
            RejectReason::UnknownVersion => "version_errors",
            RejectReason::UnknownType => "type_errors",
            RejectReason::InvalidField => "field_errors",
        }
    }
}

impl fmt::Display for RejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a frame was rejected, with the details that explain it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FrameError {
    /// More than [`MAX_ENCODED_LEN`] bytes between two delimiters. `len` is the length of the
    /// run (saturating).
    #[error("{len} bytes between delimiters (limit {MAX_ENCODED_LEN})")]
    Overflow {
        /// Bytes between the delimiters.
        len: usize,
    },
    /// The COBS encoding is malformed.
    #[error("malformed COBS: {0}")]
    Cobs(CobsError),
    /// Fewer than [`MIN_RAW_LEN`] bytes after COBS decoding.
    #[error("frame of {len} bytes is shorter than {MIN_RAW_LEN}")]
    TooShort {
        /// Decoded length.
        len: usize,
    },
    /// The CRC does not match.
    #[error("CRC mismatch: computed {computed:#06x}, stored {stored:#06x}")]
    CrcMismatch {
        /// CRC of the received bytes.
        computed: u16,
        /// CRC stored in the frame.
        stored: u16,
    },
    /// `proto_version` other than [`PROTO_VERSION`].
    #[error("unknown protocol version {version:#04x}")]
    UnknownVersion {
        /// The version byte.
        version: u8,
    },
    /// `frame_type` not defined for this receiver.
    #[error("unknown frame type {frame_type:#04x} for this receiver")]
    UnknownType {
        /// The type byte.
        frame_type: u8,
    },
    /// The payload size is not the one of the type.
    #[error("{} with a {payload_len}-byte payload (expected {})", frame_type.name(), frame_type.payload_len())]
    BadLength {
        /// The type.
        frame_type: FrameType,
        /// Payload bytes received.
        payload_len: usize,
    },
    /// A reserved field is not zero or an enumerated field is out of range.
    #[error("invalid value {value:#04x} in field {field}")]
    InvalidField {
        /// Name of the field in the specification.
        field: &'static str,
        /// Its value.
        value: u8,
    },
}

impl FrameError {
    /// The reason without details.
    #[must_use]
    pub const fn reason(&self) -> RejectReason {
        match self {
            FrameError::Overflow { .. } => RejectReason::Overflow,
            FrameError::Cobs(_) => RejectReason::CobsError,
            FrameError::TooShort { .. } => RejectReason::TooShort,
            FrameError::CrcMismatch { .. } => RejectReason::CrcMismatch,
            FrameError::UnknownVersion { .. } => RejectReason::UnknownVersion,
            FrameError::UnknownType { .. } => RejectReason::UnknownType,
            FrameError::BadLength { .. } => RejectReason::BadLength,
            FrameError::InvalidField { .. } => RejectReason::InvalidField,
        }
    }
}

/// A raw frame (before COBS) in a fixed buffer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RawFrame {
    buf: [u8; MAX_RAW_LEN],
    len: usize,
}

impl RawFrame {
    /// The bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl fmt::Debug for RawFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RawFrame({:02x?})", self.as_bytes())
    }
}

/// A frame as it goes on the wire (COBS and the trailing delimiter) in a fixed buffer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WireFrame {
    buf: [u8; MAX_WIRE_LEN],
    len: usize,
}

impl WireFrame {
    /// The bytes, delimiter included.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl fmt::Debug for WireFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WireFrame({:02x?})", self.as_bytes())
    }
}

impl<M: Message> Frame<M> {
    /// Builds a frame.
    #[must_use]
    pub const fn new(seq: u16, message: M) -> Self {
        Self { seq, message }
    }

    /// The raw frame: header, payload and CRC (little-endian).
    #[must_use]
    pub fn encode_raw(&self) -> RawFrame {
        let frame_type = self.message.frame_type();
        let payload_len = frame_type.payload_len();
        let mut buf = [0u8; MAX_RAW_LEN];
        buf[0] = PROTO_VERSION;
        buf[1] = frame_type.code();
        buf[2..4].copy_from_slice(&self.seq.to_le_bytes());
        self.message
            .write_payload(&mut buf[HEADER_LEN..HEADER_LEN + payload_len]);
        let crc_at = HEADER_LEN + payload_len;
        let crc = crc16(&buf[..crc_at]);
        buf[crc_at..crc_at + CRC_LEN].copy_from_slice(&crc.to_le_bytes());
        RawFrame {
            buf,
            len: crc_at + CRC_LEN,
        }
    }

    /// The bytes to send: COBS of the raw frame followed by the delimiter.
    #[must_use]
    pub fn encode_wire(&self) -> WireFrame {
        let raw = self.encode_raw();
        let mut buf = [0u8; MAX_WIRE_LEN];
        // A raw frame of at most 14 bytes encodes to at most 15: the buffer always fits.
        let n = cobs::encode(raw.as_bytes(), &mut buf[..MAX_WIRE_LEN - 1]).unwrap_or(0);
        buf[n] = DELIMITER;
        WireFrame { buf, len: n + 1 }
    }

    /// Decodes a raw frame (checks 3 to 8 of section 5, in that order).
    ///
    /// # Errors
    /// The first check that fails.
    pub fn decode_raw(raw: &[u8]) -> Result<Self, FrameError> {
        if raw.len() < MIN_RAW_LEN {
            return Err(FrameError::TooShort { len: raw.len() });
        }
        let crc_at = raw.len() - CRC_LEN;
        let computed = crc16(&raw[..crc_at]);
        let stored = u16::from_le_bytes([raw[crc_at], raw[crc_at + 1]]);
        if computed != stored {
            return Err(FrameError::CrcMismatch { computed, stored });
        }
        if raw[0] != PROTO_VERSION {
            return Err(FrameError::UnknownVersion { version: raw[0] });
        }
        let frame_type = match FrameType::from_code(raw[1]) {
            Some(t) if t.receiver() == M::RECEIVER => t,
            _ => return Err(FrameError::UnknownType { frame_type: raw[1] }),
        };
        let payload = &raw[HEADER_LEN..crc_at];
        if payload.len() != frame_type.payload_len() {
            return Err(FrameError::BadLength {
                frame_type,
                payload_len: payload.len(),
            });
        }
        let message = M::read_payload(frame_type, payload)?;
        Ok(Self {
            seq: u16::from_le_bytes([raw[2], raw[3]]),
            message,
        })
    }

    /// Decodes the bytes found between two delimiters (checks 1 to 8 of section 5). An empty
    /// slice is not a frame: the stream decoder ignores it before calling this; here it is
    /// rejected as COBS `empty`.
    ///
    /// # Errors
    /// The first check that fails.
    pub fn decode_encoded(encoded: &[u8]) -> Result<Self, FrameError> {
        if encoded.len() > MAX_ENCODED_LEN {
            return Err(FrameError::Overflow { len: encoded.len() });
        }
        let mut raw = [0u8; MAX_ENCODED_LEN];
        let n = cobs::decode(encoded, &mut raw).map_err(FrameError::Cobs)?;
        Self::decode_raw(&raw[..n])
    }
}

/// Milliseconds between two `uptime_ms` values, modulo 2^32 (section 7).
#[must_use]
pub const fn uptime_elapsed_ms(previous: u32, current: u32) -> u32 {
    current.wrapping_sub(previous)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_of_the_specification_table() {
        let expected = [
            (0x01, 8, 14, 16),
            (0x02, 8, 14, 16),
            (0x03, 8, 14, 16),
            (0x10, 2, 8, 10),
            (0x11, 0, 6, 8),
        ];
        for (t, (code, payload, raw, wire)) in FrameType::ALL.iter().zip(expected) {
            assert_eq!(t.code(), code);
            assert_eq!(FrameType::from_code(code), Some(*t));
            assert_eq!(t.payload_len(), payload);
            assert_eq!(t.raw_len(), raw);
            // Wire length is a property of COBS: every v1 frame is below 254 bytes.
            assert_eq!(raw + 2, wire);
        }
        let heartbeat = HostFrame::new(7, HostMessage::HostHeartbeat(HostState::Paused));
        assert_eq!(heartbeat.encode_wire().as_bytes().len(), 10);
        assert_eq!(
            HostFrame::new(7, HostMessage::HelloReq)
                .encode_wire()
                .as_bytes()
                .len(),
            8
        );
    }

    #[test]
    fn code_tables_are_bijective() {
        for code in 0..=255u8 {
            if let Some(e) = EventCode::from_code(code) {
                assert_eq!(e.code(), code);
            }
            if let Some(h) = HostState::from_code(code) {
                assert_eq!(h.code(), code);
            }
            if let Some(l) = led_from_code(code) {
                assert_eq!(led_code(l), code);
            }
            assert_eq!(Inputs::from_bits(code).is_some(), code <= 7);
            assert_eq!(Flags::from_bits(code).is_some(), code <= 3);
        }
        assert_eq!((1..=7).filter_map(EventCode::from_code).count(), 7);
    }

    #[test]
    fn supervisor_mapping_of_section_9_1() {
        use SupervisorState as S;
        let table = [
            (S::Idle, HostState::Idle),
            (S::Ready, HostState::Idle),
            (S::Active, HostState::SessionActive),
            (S::Degraded, HostState::SessionActive),
            (S::Paused, HostState::Paused),
            (S::Stopped, HostState::Paused),
            (S::Fault, HostState::Fault),
        ];
        assert_eq!(table.len(), S::ALL.len());
        for (s, h) in table {
            assert_eq!(HostState::from_supervisor(s), h, "{s}");
        }
    }

    #[test]
    fn round_trip_of_every_message_shape() {
        let fw = PeripheralFirmware {
            fw_major: 1,
            fw_minor: 2,
            fw_patch: 3,
            hw_rev: 4,
            device_serial: 0x0102_0304,
        };
        let node = [
            NodeMessage::Hello(fw),
            NodeMessage::Status(Status {
                uptime_ms: u32::MAX,
                inputs: Inputs::new(true, false, true),
                flags: Flags::new(true, false),
                led_state: LedState::Engaged,
            }),
            NodeMessage::Event(Event {
                uptime_ms: 0,
                code: EventCode::StopAsserted,
                inputs: Inputs::new(false, true, false),
                flags: Flags::new(false, true),
            }),
        ];
        for (i, m) in node.into_iter().enumerate() {
            let f = NodeFrame::new(i as u16 * 30_000, m);
            let wire = f.encode_wire();
            let (last, body) = wire.as_bytes().split_last().unwrap();
            assert_eq!(*last, DELIMITER);
            assert!(!body.contains(&0));
            assert_eq!(NodeFrame::decode_encoded(body), Ok(f));
            assert_eq!(NodeFrame::decode_raw(f.encode_raw().as_bytes()), Ok(f));
            // The other receiver does not accept it.
            assert_eq!(
                HostFrame::decode_encoded(body).map_err(|e| e.reason()),
                Err(RejectReason::UnknownType)
            );
        }
        for m in [
            HostMessage::HelloReq,
            HostMessage::HostHeartbeat(HostState::Fault),
        ] {
            let f = HostFrame::new(65_535, m);
            let raw = f.encode_raw();
            assert_eq!(HostFrame::decode_raw(raw.as_bytes()), Ok(f));
            assert_eq!(
                NodeFrame::decode_raw(raw.as_bytes()).map_err(|e| e.reason()),
                Err(RejectReason::UnknownType)
            );
        }
    }

    #[test]
    fn uptime_difference_wraps() {
        assert_eq!(uptime_elapsed_ms(u32::MAX, 0), 1);
        assert_eq!(uptime_elapsed_ms(5, 5), 0);
        assert_eq!(uptime_elapsed_ms(10, 5), u32::MAX - 4);
    }
}
