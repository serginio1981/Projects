//! State of the safety peripheral as the runtime consumes it (`peripheral-state.schema.json`).
//!
//! The same shape serves the real node over the serial link, the simulated link, the
//! WebSocket simulator, the input script and a replay. The fail-safe rule is part of the
//! contract: without a link the clutch and the auxiliary button read released and the stop
//! reads asserted.

use serde::{Deserialize, Serialize};

use crate::error::{check, ContractError, Validate};
use crate::serde_util::nullable;

str_enum! {
    /// Where a peripheral state comes from.
    pub enum PeripheralSource {
        Serial => "serial",
        LinkSim => "link_sim",
        SimWs => "sim_ws",
        SimScript => "sim_script",
        Replay => "replay",
    }
}

str_enum! {
    /// State of the node indicator, when the node reports it.
    pub enum LedState {
        Off => "off",
        Idle => "idle",
        Engaged => "engaged",
        StoppedOrFault => "stopped_or_fault",
    }
}

/// The four logical inputs of the peripheral (`peripheral-state#/$defs/inputs`).
///
/// This is also the `data` of the WebSocket client message `peripheral_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeripheralInputs {
    /// Whether the link with the node is alive.
    pub connected: bool,
    /// Clutch pedal held down.
    pub clutch_pressed: bool,
    /// Stop asserted (latched in the node, or forced by the fail-safe rule).
    pub stop_asserted: bool,
    /// Auxiliary button held down.
    pub aux_pressed: bool,
}

impl PeripheralInputs {
    /// Initial state of a simulated peripheral: connected, everything released, stop inactive.
    pub const INITIAL: PeripheralInputs = PeripheralInputs {
        connected: true,
        clutch_pressed: false,
        stop_asserted: false,
        aux_pressed: false,
    };

    /// State without a link, as the fail-safe rule defines it.
    pub const DISCONNECTED: PeripheralInputs = PeripheralInputs {
        connected: false,
        clutch_pressed: false,
        stop_asserted: true,
        aux_pressed: false,
    };

    /// Applies the fail-safe rule: without a link, clutch and auxiliary read released and the
    /// stop reads asserted. A connected state is returned unchanged.
    #[must_use]
    pub const fn fail_safe(self) -> PeripheralInputs {
        if self.connected {
            self
        } else {
            PeripheralInputs::DISCONNECTED
        }
    }

    /// Whether the state already satisfies the fail-safe rule.
    #[must_use]
    pub const fn is_fail_safe(self) -> bool {
        self.connected || (!self.clutch_pressed && self.stop_asserted && !self.aux_pressed)
    }
}

impl Validate for PeripheralInputs {
    fn validate(&self) -> Result<(), ContractError> {
        check::ensure(
            self.is_fail_safe(),
            "connected",
            "without a link the clutch and the auxiliary must read released and the stop asserted",
        )
    }
}

/// Flags reported by the node in its last status frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeripheralFlags {
    /// The node restarted because of its watchdog.
    pub watchdog_reset: bool,
    /// The node stopped hearing the host.
    pub host_timeout: bool,
}

/// Identity of the node firmware, known after its hello frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeripheralFirmware {
    /// Firmware major version.
    pub fw_major: u8,
    /// Firmware minor version.
    pub fw_minor: u8,
    /// Firmware patch version.
    pub fw_patch: u8,
    /// Hardware revision.
    pub hw_rev: u8,
    /// Serial number of the node.
    pub device_serial: u32,
}

/// Link counters since the adapter started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeripheralCounters {
    /// Frames received and accepted.
    pub frames_ok: u64,
    /// Frames discarded: COBS decoding failed.
    pub cobs_errors: u64,
    /// Frames discarded: wrong length.
    pub length_errors: u64,
    /// Frames discarded: checksum mismatch.
    pub crc_errors: u64,
    /// Frames discarded: unsupported protocol version.
    pub version_errors: u64,
    /// Frames discarded: unknown frame type.
    pub type_errors: u64,
    /// Frames discarded: a field outside its range.
    pub field_errors: u64,
    /// Frames lost according to the gaps in the sequence numbers.
    pub frames_lost: u64,
    /// Sequence numbers that went backwards or repeated.
    pub seq_anomalies: u64,
    /// Times the link was declared lost.
    pub link_losses: u64,
}

impl PeripheralCounters {
    fn members(&self) -> [(&'static str, u64); 10] {
        [
            ("frames_ok", self.frames_ok),
            ("cobs_errors", self.cobs_errors),
            ("length_errors", self.length_errors),
            ("crc_errors", self.crc_errors),
            ("version_errors", self.version_errors),
            ("type_errors", self.type_errors),
            ("field_errors", self.field_errors),
            ("frames_lost", self.frames_lost),
            ("seq_anomalies", self.seq_anomalies),
            ("link_losses", self.link_losses),
        ]
    }
}

impl Validate for PeripheralCounters {
    fn validate(&self) -> Result<(), ContractError> {
        for (name, value) in self.members() {
            check::u53(name, value)?;
        }
        Ok(())
    }
}

/// Full state of the peripheral (`peripheral-state.schema.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeripheralState {
    /// Runtime monotonic time of this state, nanoseconds.
    pub t_ns: u64,
    /// Which adapter produced it.
    pub source: PeripheralSource,
    /// Whether the link with the node is alive.
    pub connected: bool,
    /// Clutch pedal held down.
    pub clutch_pressed: bool,
    /// Stop asserted.
    pub stop_asserted: bool,
    /// Auxiliary button held down.
    pub aux_pressed: bool,
    /// Flags of the last status frame.
    pub flags: PeripheralFlags,
    /// Indicator state; `None` when the source does not report it.
    #[serde(deserialize_with = "nullable")]
    pub led_state: Option<LedState>,
    /// Sequence number of the last frame; `None` before the first one or for simulated sources.
    #[serde(deserialize_with = "nullable")]
    pub last_seq: Option<u16>,
    /// Node uptime in the last frame, milliseconds.
    #[serde(deserialize_with = "nullable")]
    pub last_uptime_ms: Option<u32>,
    /// Firmware identity; `None` until the node says hello.
    #[serde(deserialize_with = "nullable")]
    pub firmware: Option<PeripheralFirmware>,
    /// Link counters.
    pub counters: PeripheralCounters,
}

impl PeripheralState {
    /// A state for a source without a physical link (script, WebSocket simulator, replay):
    /// no indicator, sequence, uptime or firmware, counters at zero. The fail-safe rule is
    /// applied to `inputs`.
    #[must_use]
    pub fn simulated(t_ns: u64, source: PeripheralSource, inputs: PeripheralInputs) -> Self {
        let inputs = inputs.fail_safe();
        Self {
            t_ns,
            source,
            connected: inputs.connected,
            clutch_pressed: inputs.clutch_pressed,
            stop_asserted: inputs.stop_asserted,
            aux_pressed: inputs.aux_pressed,
            flags: PeripheralFlags::default(),
            led_state: None,
            last_seq: None,
            last_uptime_ms: None,
            firmware: None,
            counters: PeripheralCounters::default(),
        }
    }

    /// The four logical inputs.
    #[must_use]
    pub const fn inputs(&self) -> PeripheralInputs {
        PeripheralInputs {
            connected: self.connected,
            clutch_pressed: self.clutch_pressed,
            stop_asserted: self.stop_asserted,
            aux_pressed: self.aux_pressed,
        }
    }
}

impl Validate for PeripheralState {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("t_ns", self.t_ns)?;
        self.inputs().validate()?;
        check::nested("counters", &self.counters)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fail_safe_rule() {
        let pressed_without_link = PeripheralInputs {
            connected: false,
            clutch_pressed: true,
            stop_asserted: false,
            aux_pressed: true,
        };
        assert!(!pressed_without_link.is_fail_safe());
        assert!(pressed_without_link.validate().is_err());
        assert_eq!(
            pressed_without_link.fail_safe(),
            PeripheralInputs::DISCONNECTED
        );
        assert!(PeripheralInputs::DISCONNECTED.validate().is_ok());
        assert!(PeripheralInputs::INITIAL.validate().is_ok());

        let engaged = PeripheralInputs {
            connected: true,
            clutch_pressed: true,
            stop_asserted: false,
            aux_pressed: true,
        };
        assert_eq!(engaged.fail_safe(), engaged);
        assert!(engaged.validate().is_ok());

        // Every combination ends in a valid state after applying the rule.
        for bits in 0u8..16 {
            let inputs = PeripheralInputs {
                connected: bits & 1 != 0,
                clutch_pressed: bits & 2 != 0,
                stop_asserted: bits & 4 != 0,
                aux_pressed: bits & 8 != 0,
            };
            assert!(inputs.fail_safe().validate().is_ok());
            assert_eq!(inputs.is_fail_safe(), inputs.fail_safe() == inputs);
        }
    }

    #[test]
    fn simulated_state_is_valid_and_fail_safe() {
        let state = PeripheralState::simulated(
            5,
            PeripheralSource::SimScript,
            PeripheralInputs {
                connected: false,
                clutch_pressed: true,
                stop_asserted: false,
                aux_pressed: false,
            },
        );
        assert!(state.validate().is_ok());
        assert_eq!(state.inputs(), PeripheralInputs::DISCONNECTED);
        let text = serde_json::to_string(&state).unwrap();
        // Nullable members are written as null, never omitted.
        assert!(text
            .contains(r#""led_state":null,"last_seq":null,"last_uptime_ms":null,"firmware":null"#));
        assert_eq!(
            serde_json::from_str::<PeripheralState>(&text).unwrap(),
            state
        );
    }

    #[test]
    fn state_validation_and_strict_shape() {
        let mut state =
            PeripheralState::simulated(0, PeripheralSource::Serial, PeripheralInputs::INITIAL);
        state.counters.crc_errors = 1 << 53;
        assert_eq!(state.validate().unwrap_err().path, "counters.crc_errors");
        state.counters.crc_errors = 0;
        state.connected = false;
        assert_eq!(state.validate().unwrap_err().path, "connected");

        let good =
            PeripheralState::simulated(0, PeripheralSource::Serial, PeripheralInputs::INITIAL);
        let mut value = serde_json::to_value(&good).unwrap();
        value.as_object_mut().unwrap().remove("firmware");
        assert!(
            serde_json::from_value::<PeripheralState>(value).is_err(),
            "missing nullable member"
        );
        let mut value = serde_json::to_value(&good).unwrap();
        value["last_seq"] = serde_json::json!(65_536);
        assert!(serde_json::from_value::<PeripheralState>(value).is_err());
        let mut value = serde_json::to_value(&good).unwrap();
        value["counters"]["frames_ok"] = serde_json::json!(-1);
        assert!(serde_json::from_value::<PeripheralState>(value).is_err());
        let mut value = serde_json::to_value(&good).unwrap();
        value["led_state"] = serde_json::json!("blinking");
        assert!(serde_json::from_value::<PeripheralState>(value).is_err());
    }
}
