//! A peripheral node simulated in Rust, so that the runtime can be exercised without the C
//! firmware. It follows the observable behaviour of `firmware/pedal-node` (contract section 8
//! and the decisions of the firmware README):
//!
//! - boot: one delimiter `0x00`, `HELLO` (`seq` 0), `EVENT boot` (`seq` 1, `inputs` = stop);
//!   stop asserted, clutch and auxiliary released, `host_timeout` set;
//! - one sample per millisecond tick; clutch and auxiliary change after 5 consecutive samples,
//!   the stop asserts on the first open sample and releases on the 50th closed one;
//! - `EVENT` in the tick of each change, in the order stop, clutch, auxiliary; `STATUS` every
//!   20 ms of the node clock (cadence kept, restarted after a jump); one `HELLO` per valid
//!   `HELLO_REQ` (at most 8 owed, at most one per tick, after `STATUS`);
//! - `host_timeout` after 500 ms without a valid `HOST_HEARTBEAT`, latched until the next one,
//!   with the last `host_state` treated as `idle` meanwhile; LED rule of section 8.4;
//! - a tick more than 20 ms after the previous one (a stalled loop, [`SimNode::stall`]) puts
//!   every input back on its safe side, with an `EVENT` for each one that changes;
//! - at most 64 received bytes are processed per tick; receive limit and reject counters of
//!   section 5.
//!
//! Differences with the firmware, on purpose: there is no transmit queue (the "port" takes
//! every byte at once, so the firmware's freshness rule and its "stop not released before it
//! was reported" rule never come into play) and there is no watchdog. Timing is driven by the
//! caller ([`SimNode::tick`]) or by a [`Clock`] ([`SimNodeTransport`]), never by the
//! system clock directly.

use std::collections::VecDeque;

use starkpel_core::peripheral::{LedState, PeripheralFirmware};
use starkpel_core::time::{Clock, MonoNs};

use crate::frame::{
    Event, EventCode, Flags, HostMessage, HostState, Inputs, NodeFrame, NodeMessage, RejectReason,
    Status, DELIMITER,
};
use crate::stream::StreamDecoder;
use crate::transport::{Transport, TransportError};

/// `STATUS` period of the node, milliseconds.
pub const STATUS_PERIOD_MS: u32 = 20;
/// Silence after which the node sets `host_timeout`, milliseconds.
pub const HOST_TIMEOUT_MS: u32 = 500;
/// Consecutive samples for the clutch and the auxiliary pedal, both ways.
pub const SWITCH_DEBOUNCE_SAMPLES: u16 = 5;
/// Consecutive closed samples to release the stop.
pub const STOP_RELEASE_SAMPLES: u16 = 50;
/// Longest gap between ticks after which the node still trusts what it knew of the inputs.
pub const MAX_SAMPLE_GAP_MS: u32 = 20;
/// Received bytes processed per tick.
pub const RX_MAX_BYTES_PER_TICK: usize = 64;
/// `HELLO` answers that can be owed at the same time.
pub const HELLO_MAX_PENDING: u8 = 8;

/// Identity and start-up of a simulated node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimNodeConfig {
    /// Identity reported in `HELLO`. Defaults: firmware 0.1.0 (that of `firmware/pedal-node`),
    /// hardware revision 1, serial number 1 (those of `pedal-node-sim`).
    pub identity: PeripheralFirmware,
    /// Value of the millisecond counter at boot (0 by default; 1 reproduces the vector
    /// `event_boot` byte for byte).
    pub uptime_offset_ms: u32,
    /// Whether the boot reports `watchdog_reset`.
    pub watchdog_reset: bool,
}

impl Default for SimNodeConfig {
    fn default() -> Self {
        Self {
            identity: PeripheralFirmware {
                fw_major: 0,
                fw_minor: 1,
                fw_patch: 0,
                hw_rev: 1,
                device_serial: 1,
            },
            uptime_offset_ms: 0,
            watchdog_reset: false,
        }
    }
}

/// Counters of the simulated node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SimNodeStats {
    /// Accepted `HOST_HEARTBEAT` and `HELLO_REQ` frames.
    pub rx_frames: u64,
    /// Rejected frames, indexed like [`RejectReason::ALL`].
    pub rx_rejects: [u64; 8],
    /// Frames sent.
    pub tx_frames: u64,
    /// Ticks that came more than [`MAX_SAMPLE_GAP_MS`] after the previous one.
    pub sample_gaps: u64,
    /// Boots (the first one included).
    pub boots: u64,
}

impl SimNodeStats {
    /// Rejects counted for `reason`.
    #[must_use]
    pub fn rejects(&self, reason: RejectReason) -> u64 {
        RejectReason::ALL
            .iter()
            .position(|&r| r == reason)
            .map_or(0, |i| self.rx_rejects[i])
    }
}

/// Debounce by consecutive samples (`pn_debounce` of the firmware).
#[derive(Debug, Clone, Copy)]
struct Debounce {
    state: bool,
    run: u16,
    assert_samples: u16,
    release_samples: u16,
}

impl Debounce {
    const fn new(state: bool, assert_samples: u16, release_samples: u16) -> Self {
        Self {
            state,
            run: 0,
            assert_samples,
            release_samples,
        }
    }

    /// Takes a sample; true when the debounced state changed.
    fn sample(&mut self, raw: bool) -> bool {
        if raw == self.state {
            self.run = 0;
            return false;
        }
        let needed = if raw {
            self.assert_samples
        } else {
            self.release_samples
        };
        self.run += 1;
        if self.run >= needed {
            self.state = raw;
            self.run = 0;
            true
        } else {
            false
        }
    }
}

/// The simulated node. Drive it with [`SimNode::tick`] (one call per millisecond of the node),
/// give it the host's bytes with [`SimNode::receive`] and collect its bytes with
/// [`SimNode::take_tx`].
#[derive(Debug, Clone)]
pub struct SimNode {
    config: SimNodeConfig,
    // Raw switches.
    clutch_raw: bool,
    aux_raw: bool,
    stop_open: bool,
    // Debounced state.
    stop: Debounce,
    clutch: Debounce,
    aux: Debounce,
    inputs: Inputs,
    flags: Flags,
    led: LedState,
    host_state: HostState,
    host_ref_ms: u32,
    hello_pending: u8,
    // Schedule.
    now_ms: u32,
    last_tick_ms: u32,
    next_status_ms: u32,
    // Serial.
    tx_seq: u16,
    rx: StreamDecoder<HostMessage>,
    rx_fifo: VecDeque<u8>,
    tx: Vec<u8>,
    stats: SimNodeStats,
}

impl SimNode {
    /// Powers the node on: boot frames are queued at once, at uptime
    /// `config.uptime_offset_ms`. The switches start released, with the stop loop closed.
    #[must_use]
    pub fn boot(config: SimNodeConfig) -> Self {
        let mut node = Self {
            config,
            clutch_raw: false,
            aux_raw: false,
            stop_open: false,
            stop: Debounce::new(true, 1, STOP_RELEASE_SAMPLES),
            clutch: Debounce::new(false, SWITCH_DEBOUNCE_SAMPLES, SWITCH_DEBOUNCE_SAMPLES),
            aux: Debounce::new(false, SWITCH_DEBOUNCE_SAMPLES, SWITCH_DEBOUNCE_SAMPLES),
            inputs: Inputs::new(false, true, false),
            flags: Flags::new(false, true),
            led: LedState::StoppedOrFault,
            host_state: HostState::Idle,
            host_ref_ms: 0,
            hello_pending: 0,
            now_ms: 0,
            last_tick_ms: 0,
            next_status_ms: 0,
            tx_seq: 0,
            rx: StreamDecoder::new(),
            rx_fifo: VecDeque::new(),
            tx: Vec::new(),
            stats: SimNodeStats::default(),
        };
        node.init();
        node
    }

    /// Power-on reset (or a watchdog reset when `watchdog` is true): the node boots again,
    /// keeping its switches and its counters; received bytes not processed yet are lost.
    pub fn reset(&mut self, watchdog: bool) {
        self.config.watchdog_reset = watchdog;
        self.init();
    }

    fn init(&mut self) {
        let now = self.config.uptime_offset_ms;
        self.now_ms = now;
        self.stats.boots = self.stats.boots.saturating_add(1);
        self.flags = Flags::new(self.config.watchdog_reset, true);
        self.init_debouncers();
        self.inputs = Inputs::new(false, true, false);
        self.last_tick_ms = now;
        self.host_state = HostState::Idle;
        self.host_ref_ms = now;
        self.hello_pending = 0;
        self.next_status_ms = now.wrapping_add(STATUS_PERIOD_MS);
        self.tx_seq = 0;
        self.rx.reset();
        self.rx_fifo.clear();
        self.led = self.compute_led();
        // A reset may have cut a frame: one delimiter closes it before HELLO.
        self.tx.push(DELIMITER);
        self.emit(NodeMessage::Hello(self.config.identity));
        self.emit_event(EventCode::Boot);
    }

    fn init_debouncers(&mut self) {
        self.stop = Debounce::new(true, 1, STOP_RELEASE_SAMPLES);
        self.clutch = Debounce::new(false, SWITCH_DEBOUNCE_SAMPLES, SWITCH_DEBOUNCE_SAMPLES);
        self.aux = Debounce::new(false, SWITCH_DEBOUNCE_SAMPLES, SWITCH_DEBOUNCE_SAMPLES);
    }

    /// Presses (true) or releases the clutch pedal.
    pub fn set_clutch(&mut self, pressed: bool) {
        self.clutch_raw = pressed;
    }

    /// Presses (true) or releases the auxiliary pedal.
    pub fn set_aux(&mut self, pressed: bool) {
        self.aux_raw = pressed;
    }

    /// Presses the stop button, opening the normally-closed loop (true), or releases it.
    /// A cut cable looks the same.
    pub fn set_stop_pressed(&mut self, pressed: bool) {
        self.stop_open = pressed;
    }

    /// Bytes from the host; processed by the following ticks (at most 64 per tick).
    pub fn receive(&mut self, bytes: &[u8]) {
        self.rx_fifo.extend(bytes);
    }

    /// Takes the bytes the node has sent since the last call.
    pub fn take_tx(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.tx)
    }

    /// Bytes sent and not taken yet.
    #[must_use]
    pub fn pending_tx(&self) -> &[u8] {
        &self.tx
    }

    /// The firmware loop does not run for `ms` milliseconds: the counter jumps and the next
    /// tick finds the gap (a gap over 20 ms is a blind interval).
    pub fn stall(&mut self, ms: u32) {
        self.now_ms = self.now_ms.wrapping_add(ms);
    }

    /// Debounced inputs.
    #[must_use]
    pub const fn inputs(&self) -> Inputs {
        self.inputs
    }

    /// Current flags.
    #[must_use]
    pub const fn flags(&self) -> Flags {
        self.flags
    }

    /// Current indicator state.
    #[must_use]
    pub const fn led_state(&self) -> LedState {
        self.led
    }

    /// Host state as the node holds it (`idle` while `host_timeout` is set).
    #[must_use]
    pub const fn host_state(&self) -> HostState {
        self.host_state
    }

    /// Millisecond counter of the node (wraps every 2^32 ms).
    #[must_use]
    pub const fn uptime_ms(&self) -> u32 {
        self.now_ms
    }

    /// Counters.
    #[must_use]
    pub const fn stats(&self) -> &SimNodeStats {
        &self.stats
    }

    /// One iteration of the firmware loop, one millisecond after the previous one.
    pub fn tick(&mut self) {
        self.now_ms = self.now_ms.wrapping_add(1);
        let now = self.now_ms;
        self.poll_rx(now);
        self.update_host_timeout(now);
        self.sample_inputs(now);
        self.led = self.compute_led();
        self.emit_periodic(now);
    }

    fn emit(&mut self, message: NodeMessage) {
        let wire = NodeFrame::new(self.tx_seq, message).encode_wire();
        self.tx_seq = self.tx_seq.wrapping_add(1);
        self.tx.extend_from_slice(wire.as_bytes());
        self.stats.tx_frames = self.stats.tx_frames.saturating_add(1);
    }

    fn emit_event(&mut self, code: EventCode) {
        self.emit(NodeMessage::Event(Event {
            uptime_ms: self.now_ms,
            code,
            inputs: self.inputs,
            flags: self.flags,
        }));
    }

    fn set_input(&mut self, mask: u8, on: bool) {
        let bits = if on {
            self.inputs.bits() | mask
        } else {
            self.inputs.bits() & !mask
        };
        // Only defined bits are ever set here.
        self.inputs = Inputs::from_bits(bits).unwrap_or(self.inputs);
    }

    fn poll_rx(&mut self, now: u32) {
        let n = self.rx_fifo.len().min(RX_MAX_BYTES_PER_TICK);
        for _ in 0..n {
            let Some(b) = self.rx_fifo.pop_front() else {
                break;
            };
            match self.rx.push(b) {
                Some(Ok(frame)) => {
                    self.stats.rx_frames = self.stats.rx_frames.saturating_add(1);
                    match frame.message {
                        HostMessage::HostHeartbeat(state) => {
                            self.host_ref_ms = now;
                            self.flags = Flags::new(self.flags.watchdog_reset(), false);
                            self.host_state = state;
                        }
                        HostMessage::HelloReq => {
                            if self.hello_pending < HELLO_MAX_PENDING {
                                self.hello_pending += 1;
                            }
                        }
                    }
                }
                Some(Err(e)) => {
                    let reason = e.reason();
                    if let Some(i) = RejectReason::ALL.iter().position(|&r| r == reason) {
                        self.stats.rx_rejects[i] = self.stats.rx_rejects[i].saturating_add(1);
                    }
                }
                None => {}
            }
        }
    }

    fn update_host_timeout(&mut self, now: u32) {
        if !self.flags.host_timeout() && now.wrapping_sub(self.host_ref_ms) >= HOST_TIMEOUT_MS {
            self.flags = Flags::new(self.flags.watchdog_reset(), true);
            self.host_state = HostState::Idle;
        }
    }

    fn distrust_inputs(&mut self) {
        self.stats.sample_gaps = self.stats.sample_gaps.saturating_add(1);
        self.init_debouncers();
        if !self.inputs.stop_asserted() {
            self.set_input(Inputs::STOP_ASSERTED, true);
            self.emit_event(EventCode::StopAsserted);
        }
        if self.inputs.clutch_pressed() {
            self.set_input(Inputs::CLUTCH_PRESSED, false);
            self.emit_event(EventCode::ClutchUp);
        }
        if self.inputs.aux_pressed() {
            self.set_input(Inputs::AUX_PRESSED, false);
            self.emit_event(EventCode::AuxUp);
        }
    }

    fn sample_inputs(&mut self, now: u32) {
        let since_last = now.wrapping_sub(self.last_tick_ms);
        let new_sample = since_last != 0;
        if since_last > MAX_SAMPLE_GAP_MS {
            self.distrust_inputs();
        }
        self.last_tick_ms = now;

        let stop_open = self.stop_open;
        if (new_sample || stop_open) && self.stop.sample(stop_open) {
            let asserted = self.stop.state;
            self.set_input(Inputs::STOP_ASSERTED, asserted);
            self.emit_event(if asserted {
                EventCode::StopAsserted
            } else {
                EventCode::StopReleased
            });
        }
        if !new_sample {
            return;
        }
        if self.clutch.sample(self.clutch_raw) {
            let pressed = self.clutch.state;
            self.set_input(Inputs::CLUTCH_PRESSED, pressed);
            self.emit_event(if pressed {
                EventCode::ClutchDown
            } else {
                EventCode::ClutchUp
            });
        }
        if self.aux.sample(self.aux_raw) {
            let pressed = self.aux.state;
            self.set_input(Inputs::AUX_PRESSED, pressed);
            self.emit_event(if pressed {
                EventCode::AuxDown
            } else {
                EventCode::AuxUp
            });
        }
    }

    fn compute_led(&self) -> LedState {
        if self.inputs.stop_asserted()
            || self.flags.host_timeout()
            || self.host_state == HostState::Fault
        {
            LedState::StoppedOrFault
        } else if self.host_state == HostState::Idle {
            LedState::Off
        } else if self.inputs.clutch_pressed() && self.host_state == HostState::SessionActive {
            LedState::Engaged
        } else {
            LedState::Idle
        }
    }

    fn emit_periodic(&mut self, now: u32) {
        if !status_not_due_yet(now, self.next_status_ms) {
            self.emit(NodeMessage::Status(Status {
                uptime_ms: now,
                inputs: self.inputs,
                flags: self.flags,
                led_state: self.led,
            }));
            self.next_status_ms = self.next_status_ms.wrapping_add(STATUS_PERIOD_MS);
            if !status_not_due_yet(now, self.next_status_ms) {
                self.next_status_ms = now.wrapping_add(STATUS_PERIOD_MS);
            }
        }
        if self.hello_pending > 0 {
            self.hello_pending -= 1;
            self.emit(NodeMessage::Hello(self.config.identity));
        }
    }
}

/// True while the scheduled instant lies ahead of `now`, at most one period away (modulo
/// 2^32). Anything else means `STATUS` is due.
const fn status_not_due_yet(now: u32, next: u32) -> bool {
    let wait = next.wrapping_sub(now);
    wait >= 1 && wait <= STATUS_PERIOD_MS
}

/// A [`SimNode`] behind the [`Transport`] trait, driven by a [`Clock`]: every `read` or
/// `write` first runs the node ticks due by `clock.now()` (one per elapsed millisecond since
/// the node booted, all of them, without skipping). Bytes written by the host are received by
/// the node at its next tick.
///
/// The line can be cut in either direction to simulate a broken cable or a silent host.
#[derive(Debug)]
pub struct SimNodeTransport<C> {
    node: SimNode,
    clock: C,
    boot_at: MonoNs,
    ticks_done: u64,
    node_to_host_cut: bool,
    host_to_node_cut: bool,
}

impl<C: Clock> SimNodeTransport<C> {
    /// Plugs a node booted with `config` at `clock.now()`.
    pub fn new(config: SimNodeConfig, clock: C) -> Self {
        let boot_at = clock.now();
        Self {
            node: SimNode::boot(config),
            clock,
            boot_at,
            ticks_done: 0,
            node_to_host_cut: false,
            host_to_node_cut: false,
        }
    }

    /// Runs the ticks due by the clock.
    pub fn advance(&mut self) {
        let elapsed_ms = self.clock.now().saturating_since(self.boot_at).as_millis();
        let due = u64::try_from(elapsed_ms).unwrap_or(u64::MAX);
        while self.ticks_done < due {
            self.node.tick();
            self.ticks_done += 1;
            if self.node_to_host_cut {
                self.node.tx.clear();
            }
        }
    }

    /// The node (to read its state).
    #[must_use]
    pub const fn node(&self) -> &SimNode {
        &self.node
    }

    /// The node (to move its switches or reset it). Run [`SimNodeTransport::advance`] first
    /// if the change must happen at the current time rather than at the last tick run.
    pub fn node_mut(&mut self) -> &mut SimNode {
        &mut self.node
    }

    /// Cuts (true) or restores the node-to-host direction: the node keeps running but its
    /// bytes are lost.
    pub fn set_node_to_host_cut(&mut self, cut: bool) {
        self.node_to_host_cut = cut;
        if cut {
            self.node.tx.clear();
        }
    }

    /// Cuts (true) or restores the host-to-node direction: the host's bytes are lost.
    pub fn set_host_to_node_cut(&mut self, cut: bool) {
        self.host_to_node_cut = cut;
    }
}

impl<C: Clock> Transport for SimNodeTransport<C> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
        self.advance();
        let n = buf.len().min(self.node.tx.len());
        buf[..n].copy_from_slice(&self.node.tx[..n]);
        self.node.tx.drain(..n);
        Ok(n)
    }

    fn write(&mut self, data: &[u8]) -> Result<usize, TransportError> {
        self.advance();
        if !self.host_to_node_cut {
            self.node.receive(data);
        }
        Ok(data.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{HostFrame, NodeFrame};
    use crate::stream::StreamDecoder;

    fn frames(bytes: &[u8]) -> Vec<NodeFrame> {
        let mut d = StreamDecoder::<NodeMessage>::new();
        d.feed(bytes).map(|r| r.unwrap()).collect()
    }

    #[test]
    fn debounce_counts_consecutive_samples() {
        let mut d = Debounce::new(false, 5, 5);
        for _ in 0..4 {
            assert!(!d.sample(true));
        }
        assert!(!d.sample(false), "a bounce restarts the count");
        for _ in 0..4 {
            assert!(!d.sample(true));
        }
        assert!(d.sample(true));
        assert!(d.state);
    }

    #[test]
    fn status_every_20_ms_and_stop_released_at_50_ms() {
        let mut node = SimNode::boot(SimNodeConfig::default());
        let boot = frames(&node.take_tx());
        assert_eq!(boot.len(), 2);
        let mut statuses = Vec::new();
        let mut released_at = None;
        for _ in 0..200 {
            node.tick();
            for f in frames(&node.take_tx()) {
                match f.message {
                    NodeMessage::Status(s) => statuses.push(s.uptime_ms),
                    NodeMessage::Event(e) if e.code == EventCode::StopReleased => {
                        released_at = Some(e.uptime_ms);
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
        }
        assert_eq!(released_at, Some(50));
        assert_eq!(statuses, (1..=10).map(|k| k * 20).collect::<Vec<u32>>());
    }

    #[test]
    fn host_timeout_latches_and_clears_with_a_heartbeat() {
        let mut node = SimNode::boot(SimNodeConfig::default());
        let hb =
            HostFrame::new(0, HostMessage::HostHeartbeat(HostState::SessionActive)).encode_wire();
        node.receive(hb.as_bytes());
        node.tick();
        assert!(!node.flags().host_timeout());
        assert_eq!(node.host_state(), HostState::SessionActive);
        // The heartbeat was processed at uptime 1.
        for _ in 0..499 {
            node.tick();
        }
        assert_eq!(node.uptime_ms(), 500);
        assert!(!node.flags().host_timeout(), "499 ms after the heartbeat");
        node.tick();
        assert!(node.flags().host_timeout(), "500 ms after the heartbeat");
        assert_eq!(node.host_state(), HostState::Idle);
        assert_eq!(node.led_state(), LedState::StoppedOrFault);
    }

    #[test]
    fn blind_interval_puts_inputs_on_their_safe_side() {
        let mut node = SimNode::boot(SimNodeConfig::default());
        node.set_clutch(true);
        for _ in 0..100 {
            node.tick();
        }
        assert_eq!(node.inputs(), Inputs::new(true, false, false));
        node.take_tx();
        node.stall(21);
        node.tick();
        let events: Vec<_> = frames(&node.take_tx())
            .into_iter()
            .filter_map(|f| match f.message {
                NodeMessage::Event(e) => Some(e.code),
                _ => None,
            })
            .collect();
        assert_eq!(events, [EventCode::StopAsserted, EventCode::ClutchUp]);
        assert_eq!(node.stats().sample_gaps, 1);
    }
}
