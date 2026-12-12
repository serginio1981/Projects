//! Host side of the peripheral link (`contracts/specs/pedal-protocol.md`, sections 6, 7 and 9):
//! a pure state machine. It does no I/O and reads no clock: every call receives the current
//! time and the received bytes, and leaves the bytes to send and the events in a
//! [`LinkOutput`]. The resulting [`PeripheralState`] always satisfies the fail-safe rule.
//!
//! Timing rules (provisional design targets of the contract):
//! - the peripheral is **connected** while a `STATUS` was accepted in the last
//!   [`STATUS_TIMEOUT`] (100 ms). More than that without one (101 ms: lost; exactly 100 ms:
//!   still connected) means **peripheral lost**: clutch and auxiliary released, stop asserted.
//!   Only `STATUS` renews the deadline; `EVENT` and `HELLO` do not;
//! - before the first `STATUS` after [`PeripheralLink::open`] the state is the lost one;
//! - while connected, an accepted `EVENT` changes the effective inputs at once; while lost it
//!   is counted and reported but changes nothing;
//! - `HELLO_REQ` is sent when the link opens and every `hello_retry_period` (1 s) until a
//!   `HELLO` is accepted; `HOST_HEARTBEAT` when the link opens, every `heartbeat_period`
//!   (100 ms, at most 200 ms) and at once when the announced host state changes.
//!
//! Received bytes are stamped with the `now` of the call that delivers them (section 7: the
//! edge equipment times frames with its own clock on reception). The deadline is checked
//! **before** the bytes of a call are processed: a `STATUS` delivered 150 ms after the
//! previous one first lets the link be declared lost and then reconnects it. The caller must
//! therefore call [`PeripheralLink::step`] at least at [`PeripheralLink::next_deadline`] and
//! whenever bytes arrive.

use std::time::Duration;

use starkpel_core::peripheral::{
    LedState, PeripheralCounters, PeripheralFirmware, PeripheralFlags, PeripheralInputs,
    PeripheralSource, PeripheralState,
};
use starkpel_core::time::MonoNs;
use starkpel_core::MAX_SAFE_INTEGER;
use thiserror::Error;

use crate::frame::{
    Event, FrameError, HostFrame, HostMessage, HostState, NodeFrame, NodeMessage, RejectReason,
};
use crate::stream::StreamDecoder;

/// Longest silence without an accepted `STATUS` that still counts as connected.
pub const STATUS_TIMEOUT: Duration = Duration::from_millis(100);
/// Longest allowed heartbeat period (the contract asks for at least 5 Hz).
pub const MAX_HEARTBEAT_PERIOD: Duration = Duration::from_millis(200);
/// Recommended heartbeat period (section 9.1).
pub const DEFAULT_HEARTBEAT_PERIOD: Duration = Duration::from_millis(100);
/// Period of `HELLO_REQ` while no `HELLO` has been accepted (section 9.1).
pub const DEFAULT_HELLO_RETRY_PERIOD: Duration = Duration::from_secs(1);

/// Configuration of a [`PeripheralLink`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkConfig {
    /// `source` written in the state: [`PeripheralSource::Serial`] for a physical node,
    /// [`PeripheralSource::LinkSim`] for a simulated one speaking the same protocol.
    pub source: PeripheralSource,
    /// Period of `HOST_HEARTBEAT`; more than zero and at most [`MAX_HEARTBEAT_PERIOD`].
    pub heartbeat_period: Duration,
    /// Period of `HELLO_REQ` until a `HELLO` is accepted; more than zero.
    pub hello_retry_period: Duration,
}

impl LinkConfig {
    /// Defaults of the contract for `source`.
    #[must_use]
    pub const fn new(source: PeripheralSource) -> Self {
        Self {
            source,
            heartbeat_period: DEFAULT_HEARTBEAT_PERIOD,
            hello_retry_period: DEFAULT_HELLO_RETRY_PERIOD,
        }
    }
}

/// Why a [`LinkConfig`] was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ConfigError {
    /// Only `serial` and `link_sim` speak the serial protocol.
    #[error("source {0} does not speak the serial protocol (use serial or link_sim)")]
    Source(PeripheralSource),
    /// The heartbeat period is zero or longer than 200 ms.
    #[error("heartbeat period must be more than 0 and at most 200 ms, got {0:?}")]
    HeartbeatPeriod(Duration),
    /// The `HELLO_REQ` retry period is zero.
    #[error("HELLO_REQ retry period must be more than 0")]
    HelloRetryPeriod,
}

/// Why the link was declared lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LossCause {
    /// More than [`STATUS_TIMEOUT`] since the last accepted `STATUS` (received at
    /// `last_status`).
    StatusTimeout {
        /// When the last accepted `STATUS` was received.
        last_status: MonoNs,
    },
    /// The transport was closed or reopened ([`PeripheralLink::close`],
    /// [`PeripheralLink::open`]).
    TransportClosed,
}

/// Something the link observed during a call, in the order it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkEvent {
    /// The first `STATUS` after opening or after a loss was accepted.
    Connected,
    /// The link went from connected to lost.
    Lost(LossCause),
    /// The effective inputs changed (also on loss and on reconnection).
    InputsChanged {
        /// Before.
        previous: PeripheralInputs,
        /// After.
        current: PeripheralInputs,
    },
    /// An `EVENT` frame was accepted. `applied` is false when the link was lost: the event
    /// is reported but did not change the effective inputs.
    NodeEvent {
        /// The event.
        event: Event,
        /// Whether its `inputs` became the effective inputs.
        applied: bool,
    },
    /// A `HELLO` was accepted.
    Hello(PeripheralFirmware),
    /// A frame was rejected (and counted).
    Rejected(FrameError),
    /// A gap in `seq`: `count` frames are counted as lost.
    FramesLost {
        /// Frames missing between the previous and this accepted frame.
        count: u16,
        /// `seq` of the frame that revealed the gap.
        seq: u16,
    },
    /// `seq` repeated or went backwards.
    SeqAnomaly {
        /// `seq` of the previous accepted frame.
        previous: u16,
        /// `seq` received.
        received: u16,
    },
}

/// Stop and auxiliary seen at any moment since the last [`PeripheralLink::take_latches`]
/// (mailbox S2 of `docs/07-borde-tiempo-real.md`): a stop or an auxiliary press shorter than
/// a runtime tick is not lost between two reads of the levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InputLatches {
    /// The effective stop was asserted at some moment.
    pub stop: bool,
    /// The effective auxiliary pedal was pressed at some moment.
    pub aux: bool,
}

/// Bytes to send and events of one call. Reused between calls to avoid allocations: the
/// link appends, the caller drains or [`LinkOutput::clear`]s.
#[derive(Debug, Clone, Default)]
pub struct LinkOutput {
    /// Bytes to write to the transport, in order.
    pub tx: Vec<u8>,
    /// Events, in order.
    pub events: Vec<LinkEvent>,
}

impl LinkOutput {
    /// Empty output.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Empties both lists, keeping their capacity.
    pub fn clear(&mut self) {
        self.tx.clear();
        self.events.clear();
    }
}

/// The host side of the link. See the module documentation.
#[derive(Debug, Clone)]
pub struct PeripheralLink {
    config: LinkConfig,
    decoder: StreamDecoder<NodeMessage>,
    open: bool,
    now: MonoNs,

    // Transmission.
    tx_seq: u16,
    host_state: HostState,
    host_state_changed: bool,
    next_heartbeat: Option<MonoNs>,
    next_hello_req: Option<MonoNs>,

    // Reception.
    last_status_at: Option<MonoNs>,
    inputs: PeripheralInputs,
    flags: PeripheralFlags,
    led_state: Option<LedState>,
    last_seq: Option<u16>,
    seq_ref: Option<u16>,
    last_uptime_ms: Option<u32>,
    firmware: Option<PeripheralFirmware>,
    counters: PeripheralCounters,
    latches: InputLatches,
}

fn add(counter: &mut u64, n: u64) {
    // Counters saturate at the largest value a contract can carry (2^53 - 1).
    *counter = counter.saturating_add(n).min(MAX_SAFE_INTEGER);
}

fn duration_ns(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

impl PeripheralLink {
    /// A closed link in the safe state. Call [`PeripheralLink::open`] when the transport is
    /// ready.
    ///
    /// # Errors
    /// [`ConfigError`] for a source other than `serial`/`link_sim` or a period out of range.
    pub fn new(config: LinkConfig) -> Result<Self, ConfigError> {
        if !matches!(
            config.source,
            PeripheralSource::Serial | PeripheralSource::LinkSim
        ) {
            return Err(ConfigError::Source(config.source));
        }
        if config.heartbeat_period.is_zero() || config.heartbeat_period > MAX_HEARTBEAT_PERIOD {
            return Err(ConfigError::HeartbeatPeriod(config.heartbeat_period));
        }
        if config.hello_retry_period.is_zero() {
            return Err(ConfigError::HelloRetryPeriod);
        }
        Ok(Self {
            config,
            decoder: StreamDecoder::new(),
            open: false,
            now: MonoNs::ZERO,
            tx_seq: 0,
            host_state: HostState::Idle,
            host_state_changed: false,
            next_heartbeat: None,
            next_hello_req: None,
            last_status_at: None,
            inputs: PeripheralInputs::DISCONNECTED,
            flags: PeripheralFlags::default(),
            led_state: None,
            last_seq: None,
            seq_ref: None,
            last_uptime_ms: None,
            firmware: None,
            counters: PeripheralCounters::default(),
            latches: InputLatches {
                stop: true,
                aux: false,
            },
        })
    }

    /// The configuration.
    #[must_use]
    pub const fn config(&self) -> &LinkConfig {
        &self.config
    }

    /// The transport was opened (or replaced): forgets the frame in progress, the `seq`
    /// tracking, the node identity and the last reported values, keeps the counters, and
    /// queues `HELLO_REQ` and `HOST_HEARTBEAT`. A link that was connected is declared lost
    /// first. The state stays the safe one until the first `STATUS`.
    pub fn open(&mut self, now: MonoNs, out: &mut LinkOutput) {
        let now = self.advance_clock(now);
        if self.open {
            self.close(now, out);
        }
        self.open = true;
        self.decoder.reset();
        self.last_status_at = None;
        self.flags = PeripheralFlags::default();
        self.led_state = None;
        self.last_seq = None;
        self.seq_ref = None;
        self.last_uptime_ms = None;
        self.firmware = None;
        self.next_hello_req = Some(now);
        self.next_heartbeat = Some(now);
        self.transmit(now, out);
    }

    /// The transport was closed: the link is lost at once (no need to wait for the
    /// deadline) and nothing more is sent until [`PeripheralLink::open`].
    pub fn close(&mut self, now: MonoNs, out: &mut LinkOutput) {
        let _ = self.advance_clock(now);
        if self.is_connected() {
            self.declare_lost(LossCause::TransportClosed, out);
        }
        self.open = false;
        self.last_status_at = None;
        self.next_heartbeat = None;
        self.next_hello_req = None;
        self.decoder.reset();
    }

    /// Whether [`PeripheralLink::open`] was called and [`PeripheralLink::close`] was not
    /// called since.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Host state announced in the following heartbeats. A change is sent at the next
    /// [`PeripheralLink::step`] without waiting for the period.
    pub fn set_host_state(&mut self, state: HostState) {
        if state != self.host_state {
            self.host_state = state;
            self.host_state_changed = true;
        }
    }

    /// Host state being announced.
    #[must_use]
    pub const fn host_state(&self) -> HostState {
        self.host_state
    }

    /// One step: checks the deadline at `now`, processes `rx` (bytes received since the
    /// previous call, any chunking), queues what is due, and returns the state.
    ///
    /// `now` must not go back; an earlier value is treated as the latest one seen. While the
    /// link is closed, `rx` is discarded.
    pub fn step(&mut self, now: MonoNs, rx: &[u8], out: &mut LinkOutput) -> PeripheralState {
        let now = self.advance_clock(now);
        self.check_deadline(now, out);
        if self.open {
            // Byte by byte rather than through `StreamDecoder::feed`, whose iterator would keep
            // the decoder borrowed while each result updates the rest of `self`.
            for &b in rx {
                if let Some(result) = self.decoder.push(b) {
                    match result {
                        Ok(frame) => self.accept(now, frame, out),
                        Err(error) => self.reject(error, out),
                    }
                }
            }
            self.transmit(now, out);
        }
        self.state()
    }

    /// Latest instant at which [`PeripheralLink::step`] must be called again even if no byte
    /// arrives (a heartbeat or `HELLO_REQ` is due, or the link must be declared lost). `None`
    /// while closed.
    #[must_use]
    pub fn next_deadline(&self) -> Option<MonoNs> {
        if !self.open {
            return None;
        }
        let loss = self.last_status_at.map(|t| {
            t.saturating_add_nanos(duration_ns(STATUS_TIMEOUT))
                .saturating_add_nanos(1)
        });
        let pending_change = self.host_state_changed.then_some(self.now);
        [
            self.next_heartbeat,
            self.next_hello_req,
            loss,
            pending_change,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// The state as of the last call (`t_ns` is the time of that call).
    #[must_use]
    pub fn state(&self) -> PeripheralState {
        PeripheralState {
            t_ns: self.now.as_nanos(),
            source: self.config.source,
            connected: self.inputs.connected,
            clutch_pressed: self.inputs.clutch_pressed,
            stop_asserted: self.inputs.stop_asserted,
            aux_pressed: self.inputs.aux_pressed,
            flags: self.flags,
            led_state: self.led_state,
            last_seq: self.last_seq,
            last_uptime_ms: self.last_uptime_ms,
            firmware: self.firmware,
            counters: self.counters,
        }
    }

    /// Effective inputs (always fail-safe).
    #[must_use]
    pub const fn inputs(&self) -> PeripheralInputs {
        self.inputs
    }

    /// Whether the peripheral is connected (a `STATUS` was accepted within 100 ms, as of the
    /// last call).
    #[must_use]
    pub const fn is_connected(&self) -> bool {
        self.inputs.connected
    }

    /// Identity from the last accepted `HELLO` since the link was opened.
    #[must_use]
    pub const fn firmware(&self) -> Option<PeripheralFirmware> {
        self.firmware
    }

    /// Link counters (saturating at 2^53 - 1).
    #[must_use]
    pub const fn counters(&self) -> &PeripheralCounters {
        &self.counters
    }

    /// Returns whether the stop was asserted and whether the auxiliary pedal was pressed at
    /// any moment since the previous call (or since the link was created), and restarts both
    /// from the current levels.
    pub fn take_latches(&mut self) -> InputLatches {
        let taken = self.latches;
        self.latches = InputLatches {
            stop: self.inputs.stop_asserted,
            aux: self.inputs.aux_pressed,
        };
        taken
    }

    // ----------------------------------------------------------------------------------

    fn advance_clock(&mut self, now: MonoNs) -> MonoNs {
        self.now = self.now.max(now);
        self.now
    }

    fn check_deadline(&mut self, now: MonoNs, out: &mut LinkOutput) {
        if let Some(last_status) = self.last_status_at {
            if now.saturating_since(last_status) > STATUS_TIMEOUT {
                self.last_status_at = None;
                self.declare_lost(LossCause::StatusTimeout { last_status }, out);
            }
        }
    }

    fn declare_lost(&mut self, cause: LossCause, out: &mut LinkOutput) {
        add(&mut self.counters.link_losses, 1);
        out.events.push(LinkEvent::Lost(cause));
        self.set_inputs(PeripheralInputs::DISCONNECTED, out);
    }

    fn set_inputs(&mut self, current: PeripheralInputs, out: &mut LinkOutput) {
        let current = current.fail_safe();
        self.latches.stop |= current.stop_asserted;
        self.latches.aux |= current.aux_pressed;
        if current != self.inputs {
            let previous = self.inputs;
            self.inputs = current;
            out.events
                .push(LinkEvent::InputsChanged { previous, current });
        }
    }

    fn reject(&mut self, error: FrameError, out: &mut LinkOutput) {
        let c = &mut self.counters;
        let counter = match error.reason() {
            RejectReason::Overflow | RejectReason::TooShort | RejectReason::BadLength => {
                &mut c.length_errors
            }
            RejectReason::CobsError => &mut c.cobs_errors,
            RejectReason::CrcMismatch => &mut c.crc_errors,
            RejectReason::UnknownVersion => &mut c.version_errors,
            RejectReason::UnknownType => &mut c.type_errors,
            RejectReason::InvalidField => &mut c.field_errors,
        };
        add(counter, 1);
        out.events.push(LinkEvent::Rejected(error));
    }

    /// `seq` tracking of section 6.
    fn track_seq(&mut self, seq: u16, restart: bool, out: &mut LinkOutput) {
        if let (false, Some(previous)) = (restart, self.seq_ref) {
            let delta = seq.wrapping_sub(previous);
            if delta == 1 {
                // Normal.
            } else if (2..=32_767).contains(&delta) {
                let count = delta - 1;
                add(&mut self.counters.frames_lost, u64::from(count));
                out.events.push(LinkEvent::FramesLost { count, seq });
            } else {
                add(&mut self.counters.seq_anomalies, 1);
                out.events.push(LinkEvent::SeqAnomaly {
                    previous,
                    received: seq,
                });
            }
        }
        self.seq_ref = Some(seq);
        self.last_seq = Some(seq);
    }

    fn accept(&mut self, now: MonoNs, frame: NodeFrame, out: &mut LinkOutput) {
        add(&mut self.counters.frames_ok, 1);
        let is_hello = matches!(frame.message, NodeMessage::Hello(_));
        self.track_seq(frame.seq, is_hello, out);
        match frame.message {
            NodeMessage::Status(status) => {
                let was_connected = self.is_connected();
                self.last_status_at = Some(now);
                self.flags = status.flags.to_peripheral();
                self.led_state = Some(status.led_state);
                self.last_uptime_ms = Some(status.uptime_ms);
                if !was_connected {
                    out.events.push(LinkEvent::Connected);
                }
                self.set_inputs(status.inputs.connected(), out);
            }
            NodeMessage::Event(event) => {
                self.flags = event.flags.to_peripheral();
                self.last_uptime_ms = Some(event.uptime_ms);
                let applied = self.is_connected();
                if applied {
                    self.set_inputs(event.inputs.connected(), out);
                }
                out.events.push(LinkEvent::NodeEvent { event, applied });
            }
            NodeMessage::Hello(firmware) => {
                self.firmware = Some(firmware);
                self.next_hello_req = None;
                out.events.push(LinkEvent::Hello(firmware));
            }
        }
    }

    fn send(&mut self, message: HostMessage, out: &mut LinkOutput) {
        let wire = HostFrame::new(self.tx_seq, message).encode_wire();
        self.tx_seq = self.tx_seq.wrapping_add(1);
        out.tx.extend_from_slice(wire.as_bytes());
    }

    fn transmit(&mut self, now: MonoNs, out: &mut LinkOutput) {
        if let Some(at) = self.next_hello_req {
            if now >= at {
                self.send(HostMessage::HelloReq, out);
                self.next_hello_req = Some(next_instant(at, now, self.config.hello_retry_period));
            }
        }
        let heartbeat_due = self.next_heartbeat.is_some_and(|at| now >= at);
        if heartbeat_due || self.host_state_changed {
            self.send(HostMessage::HostHeartbeat(self.host_state), out);
            self.host_state_changed = false;
            let period = self.config.heartbeat_period;
            self.next_heartbeat = Some(match self.next_heartbeat {
                Some(at) if heartbeat_due => next_instant(at, now, period),
                // Sent early because the host state changed: the period restarts now.
                _ => now.saturating_add_nanos(duration_ns(period)),
            });
        }
    }
}

/// Next instant of a periodic action that was due at `at` and ran at `now`: one period after
/// `at` (no drift when a call is a little late), or one period after `now` if that is already
/// past (a long gap is not caught up with a burst).
fn next_instant(at: MonoNs, now: MonoNs, period: Duration) -> MonoNs {
    let period = duration_ns(period);
    let next = at.saturating_add_nanos(period);
    if next > now {
        next
    } else {
        now.saturating_add_nanos(period)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_saturate_at_the_contract_maximum() {
        let mut c = MAX_SAFE_INTEGER - 1;
        add(&mut c, 5);
        assert_eq!(c, MAX_SAFE_INTEGER);
        add(&mut c, u64::MAX);
        assert_eq!(c, MAX_SAFE_INTEGER);
    }

    #[test]
    fn configuration_is_checked() {
        let mut c = LinkConfig::new(PeripheralSource::Serial);
        assert!(PeripheralLink::new(c).is_ok());
        c.heartbeat_period = Duration::from_millis(201);
        assert_eq!(
            PeripheralLink::new(c).unwrap_err(),
            ConfigError::HeartbeatPeriod(Duration::from_millis(201))
        );
        c.heartbeat_period = Duration::ZERO;
        assert!(PeripheralLink::new(c).is_err());
        c.heartbeat_period = MAX_HEARTBEAT_PERIOD;
        assert!(PeripheralLink::new(c).is_ok());
        c.hello_retry_period = Duration::ZERO;
        assert_eq!(
            PeripheralLink::new(c).unwrap_err(),
            ConfigError::HelloRetryPeriod
        );
        for source in [
            PeripheralSource::SimWs,
            PeripheralSource::SimScript,
            PeripheralSource::Replay,
        ] {
            assert_eq!(
                PeripheralLink::new(LinkConfig::new(source)).unwrap_err(),
                ConfigError::Source(source)
            );
        }
    }

    #[test]
    fn next_instant_keeps_cadence_without_bursts() {
        let p = Duration::from_millis(100);
        let ms = MonoNs::from_millis;
        assert_eq!(next_instant(ms(100), ms(103), p), ms(200));
        assert_eq!(next_instant(ms(100), ms(200), p), ms(300));
        assert_eq!(next_instant(ms(100), ms(450), p), ms(550));
    }
}
