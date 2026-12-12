//! The node simulated in Rust against `PeripheralLink`, end to end through `LinkDriver`, with a
//! manual clock moved one millisecond at a time.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use starkpel_core::peripheral::{LedState, PeripheralInputs, PeripheralSource, PeripheralState};
use starkpel_core::time::{Clock, ManualClock, MonoNs};
use starkpel_hid::frame::{EventCode, HostState, NodeMessage};
use starkpel_hid::link::{LinkConfig, LinkEvent, PeripheralLink};
use starkpel_hid::sim_node::{SimNode, SimNodeConfig, SimNodeTransport};
use starkpel_hid::stream::StreamDecoder;
use starkpel_hid::LinkDriver;

type Driver = LinkDriver<SimNodeTransport<Arc<ManualClock>>>;

struct Rig {
    clock: Arc<ManualClock>,
    driver: Driver,
    events: Vec<(u64, LinkEvent)>,
}

impl Rig {
    fn new(config: SimNodeConfig) -> Self {
        let clock = Arc::new(ManualClock::new(MonoNs::from_millis(1_000)));
        let transport = SimNodeTransport::new(config, Arc::clone(&clock));
        let link = PeripheralLink::new(LinkConfig::new(PeripheralSource::LinkSim)).unwrap();
        let driver = LinkDriver::new(transport, link, clock.now());
        Self {
            clock,
            driver,
            events: Vec::new(),
        }
    }

    /// Milliseconds since the node was plugged.
    fn t(&self) -> u64 {
        (self.clock.now().as_nanos() - 1_000_000_000) / 1_000_000
    }

    fn run_ms(&mut self, ms: u64) -> PeripheralState {
        let mut state = self.driver.link().state();
        for _ in 0..ms {
            self.clock.advance(Duration::from_millis(1));
            state = self.driver.pump(self.clock.now()).unwrap();
            let t = self.t();
            self.events
                .extend(self.driver.events().iter().cloned().map(|e| (t, e)));
            assert!(state.inputs().is_fail_safe());
        }
        state
    }

    /// Runs until `pred` holds (at most `limit` ms); returns the elapsed ms.
    fn run_until(&mut self, limit: u64, pred: impl Fn(&PeripheralState) -> bool) -> u64 {
        for k in 1..=limit {
            let state = self.run_ms(1);
            if pred(&state) {
                return k;
            }
        }
        panic!("condition not reached in {limit} ms");
    }

    fn node(&mut self) -> &mut SimNode {
        self.driver.transport_mut().advance();
        self.driver.transport_mut().node_mut()
    }
}

#[test]
fn boot_bytes_match_the_contract_vectors() {
    let v = vectors("pedal-frames.json");
    let valid = v["valid"].as_array().unwrap();
    let by_name =
        |n: &str| hex(&valid.iter().find(|c| str_of(c, "name") == n).unwrap()["wire_hex"]);
    let mut node = SimNode::boot(SimNodeConfig {
        uptime_offset_ms: 1,
        ..SimNodeConfig::default()
    });
    let mut expected = vec![0u8];
    expected.extend(by_name("hello_fw_0_1_0"));
    expected.extend(by_name("event_boot"));
    assert_eq!(node.take_tx(), expected);

    let mut node = SimNode::boot(SimNodeConfig {
        uptime_offset_ms: 1,
        watchdog_reset: true,
        ..SimNodeConfig::default()
    });
    let tx = node.take_tx();
    assert!(tx.ends_with(&by_name("event_boot_after_watchdog_reset")));
}

#[test]
fn start_up_connects_and_releases_the_stop_at_50_ms() {
    let mut rig = Rig::new(SimNodeConfig::default());
    let state = rig.run_ms(19);
    assert!(!state.connected, "no STATUS yet: safe state");
    assert_eq!(state.inputs(), PeripheralInputs::DISCONNECTED);
    assert_eq!(state.firmware.unwrap().fw_minor, 1, "HELLO of the boot");
    // First STATUS at 20 ms: connected, stop still asserted (released at the 50th sample).
    let state = rig.run_ms(1);
    assert!(state.connected);
    assert!(state.stop_asserted);
    assert_eq!(state.last_uptime_ms, Some(20));
    // The heartbeat sent at open reached the node at its first tick: no host_timeout.
    assert!(!state.flags.host_timeout);
    assert_eq!(state.led_state, Some(LedState::StoppedOrFault));
    let state = rig.run_ms(30);
    assert!(!state.stop_asserted, "stop_released at 50 ms");
    assert!(rig.events.iter().any(|(t, e)| *t == 50
        && matches!(e, LinkEvent::NodeEvent { event, applied: true } if event.code == EventCode::StopReleased)));
    // The LED comes with the next STATUS (60 ms): off, because the host is idle.
    assert_eq!(state.led_state, Some(LedState::StoppedOrFault));
    let state = rig.run_ms(10);
    assert_eq!(state.led_state, Some(LedState::Off), "host idle");
    assert_eq!(state.counters.frames_lost + state.counters.seq_anomalies, 0);
    // The HELLO_REQ sent at open was answered too: two HELLO, no gap in seq.
    let hellos = rig
        .events
        .iter()
        .filter(|(_, e)| matches!(e, LinkEvent::Hello(_)))
        .count();
    assert_eq!(hellos, 2);
}

#[test]
fn inputs_heartbeat_led_and_loss_end_to_end() {
    let mut rig = Rig::new(SimNodeConfig::default());
    rig.run_ms(100);
    rig.driver.set_host_state(HostState::SessionActive);

    // Clutch: effective 5 ms after the press (debounce), through an EVENT.
    rig.node().set_clutch(true);
    let waited = rig.run_until(50, |s| s.clutch_pressed);
    assert_eq!(waited, 5);
    let state = rig.run_ms(25);
    assert_eq!(state.led_state, Some(LedState::Engaged));

    // Stop: effective in the first millisecond (no debounce to assert), before any STATUS.
    rig.node().set_stop_pressed(true);
    let waited = rig.run_until(50, |s| s.stop_asserted);
    assert_eq!(waited, 1);
    rig.node().set_stop_pressed(false);
    let waited = rig.run_until(200, |s| !s.stop_asserted);
    assert_eq!(waited, 50, "released after 50 ms of closed loop");

    // Host silent towards the node: host_timeout 500 ms after the last heartbeat it got.
    // A change of host state sends a heartbeat now; the node takes it at its next tick.
    rig.driver.set_host_state(HostState::Paused);
    rig.run_ms(1);
    rig.driver.transport_mut().set_host_to_node_cut(true);
    let waited = rig.run_until(800, |s| s.flags.host_timeout);
    // Set at the node's tick 501 ms later, seen with the next STATUS (every 20 ms).
    assert!((501..=520).contains(&waited), "{waited} ms");
    assert_eq!(
        rig.driver.link().state().led_state,
        Some(LedState::StoppedOrFault)
    );
    rig.driver.transport_mut().set_host_to_node_cut(false);
    let waited = rig.run_until(300, |s| !s.flags.host_timeout);
    assert!(waited <= 120, "{waited} ms");

    // Node silent towards the host: lost 101 ms after the last STATUS, then back.
    let losses = rig.driver.link().counters().link_losses;
    rig.driver.transport_mut().set_node_to_host_cut(true);
    let waited = rig.run_until(300, |s| !s.connected);
    assert!(
        (81..=101).contains(&waited),
        "{waited} ms (STATUS every 20 ms)"
    );
    let state = rig.driver.link().state();
    assert_eq!(state.inputs(), PeripheralInputs::DISCONNECTED);
    assert_eq!(state.counters.link_losses, losses + 1);
    rig.driver.transport_mut().set_node_to_host_cut(false);
    let waited = rig.run_until(100, |s| s.connected);
    assert!(waited <= 20);
    let state = rig.driver.link().state();
    assert!(state.clutch_pressed, "levels come back with the STATUS");
    assert!(state.counters.frames_lost > 0, "the gap is visible in seq");
    assert_eq!(state.counters.seq_anomalies, 0);
}

#[test]
fn node_reset_during_a_session() {
    let mut rig = Rig::new(SimNodeConfig::default());
    rig.run_ms(100);
    rig.node().set_clutch(true);
    let state = rig.run_ms(50);
    assert!(state.clutch_pressed && !state.stop_asserted);
    rig.events.clear();
    rig.node().reset(true);
    let state = rig.run_ms(1);
    assert!(state.stop_asserted, "EVENT boot asserts the stop at once");
    assert!(!state.clutch_pressed);
    assert!(rig
        .events
        .iter()
        .any(|(_, e)| matches!(e, LinkEvent::Hello(_))));
    let state = rig.run_ms(30);
    assert!(state.flags.watchdog_reset);
    assert_eq!(
        state.counters.seq_anomalies, 0,
        "HELLO announced the restart"
    );
    let state = rig.run_ms(30);
    assert!(!state.stop_asserted);
    assert!(
        state.clutch_pressed,
        "the clutch is still held: debounced again"
    );
}

#[test]
fn hello_req_answered_one_per_request() {
    let mut node = SimNode::boot(SimNodeConfig::default());
    node.take_tx();
    let mut rx = Vec::new();
    for seq in 0..3u16 {
        rx.extend_from_slice(
            starkpel_hid::HostFrame::new(seq, starkpel_hid::frame::HostMessage::HelloReq)
                .encode_wire()
                .as_bytes(),
        );
    }
    node.receive(&rx);
    let mut hellos = Vec::new();
    for _ in 0..10 {
        node.tick();
        let mut d = StreamDecoder::<NodeMessage>::new();
        for f in d.feed(&node.take_tx()) {
            if let NodeMessage::Hello(_) = f.unwrap().message {
                hellos.push(node.uptime_ms());
            }
        }
    }
    assert_eq!(hellos, [1, 2, 3], "one HELLO per tick, one per request");
    assert_eq!(node.stats().rx_frames, 3);
}
