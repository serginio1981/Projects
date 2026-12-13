//! `LinkDriver`: the state of a pump is the one of the newest bytes the transport holds, a
//! frame that started to leave is never cut when the transmit backlog overflows, a
//! misbehaving transport does not panic it, the work of one pump is bounded, and a
//! reconnection through `into_parts` keeps the counters of the link.

mod common;

use common::*;
use starkpel_core::peripheral::{PeripheralInputs, PeripheralSource};
use starkpel_core::time::MonoNs;
use starkpel_hid::driver::{LinkDriver, MAX_READ_PER_PUMP, MAX_TX_BACKLOG, READ_CHUNK};
use starkpel_hid::frame::{HostMessage, HostState};
use starkpel_hid::link::{LinkConfig, LinkEvent, LinkOutput, LossCause, PeripheralLink};
use starkpel_hid::stream::StreamDecoder;
use starkpel_hid::transport::{MemoryTransport, Transport, TransportError};

fn ms(v: u64) -> MonoNs {
    MonoNs::from_millis(v)
}

fn new_link() -> PeripheralLink {
    PeripheralLink::new(LinkConfig::new(PeripheralSource::Serial)).unwrap()
}

/// A transport over a byte script: reads give at most `read_max` bytes at a time; writes
/// take bytes while `write_budget` lasts (0: the transmitter is busy).
struct Scripted {
    rx: Vec<u8>,
    read_max: usize,
    written: Vec<u8>,
    write_budget: usize,
}

impl Scripted {
    fn new(rx: Vec<u8>, read_max: usize) -> Self {
        Self {
            rx,
            read_max,
            written: Vec::new(),
            write_budget: usize::MAX,
        }
    }
}

impl Transport for Scripted {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
        let n = buf.len().min(self.read_max).min(self.rx.len());
        buf[..n].copy_from_slice(&self.rx[..n]);
        self.rx.drain(..n);
        Ok(n)
    }

    fn write(&mut self, data: &[u8]) -> Result<usize, TransportError> {
        let n = data.len().min(self.write_budget);
        self.write_budget -= n;
        self.written.extend_from_slice(&data[..n]);
        Ok(n)
    }
}

/// 400 STATUS frames (6400 bytes, more than one read chunk): the clutch is held in the
/// first 300, then the stop is asserted.
fn long_backlog() -> Vec<u8> {
    let mut bytes = Vec::new();
    for k in 0..400u16 {
        let inputs = if k < 300 { CLUTCH } else { STOP };
        bytes.extend(wire(k, status(u32::from(k) * 20, inputs)));
    }
    assert!(bytes.len() > READ_CHUNK);
    bytes
}

#[test]
fn a_pump_returns_the_state_of_the_newest_bytes() {
    // After a stall of the calling thread the transport holds seconds of frames. One pump
    // must not report the clutch of an old frame while newer frames say "stop".
    let (host_end, mut node_end) = MemoryTransport::pair(1 << 20);
    let bytes = long_backlog();
    assert_eq!(node_end.write(&bytes).unwrap(), bytes.len());
    let mut driver = LinkDriver::new(host_end, new_link(), MonoNs::ZERO);
    let state = driver.pump(ms(8_000)).unwrap();
    assert!(state.connected);
    assert!(state.stop_asserted, "{state:?}");
    assert!(!state.clutch_pressed);
    assert_eq!(state.last_seq, Some(399));
    assert_eq!(driver.transport().available(), 0);
    assert_eq!(driver.stats().bytes_rx, bytes.len() as u64);
    assert_eq!(driver.stats().read_budget_hits, 0);

    // The same with a transport that gives a few bytes per read.
    let mut driver = LinkDriver::new(Scripted::new(long_backlog(), 7), new_link(), MonoNs::ZERO);
    let state = driver.pump(ms(8_000)).unwrap();
    assert!(state.stop_asserted && !state.clutch_pressed, "{state:?}");
    assert_eq!(state.last_seq, Some(399));
    assert_eq!(state.counters.frames_ok, 400);
}

#[test]
fn the_work_of_one_pump_is_bounded() {
    // A peer that never stops sending: the pump returns after MAX_READ_PER_PUMP bytes.
    struct Endless;
    impl Transport for Endless {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
            buf.fill(0x55);
            Ok(buf.len())
        }
        fn write(&mut self, data: &[u8]) -> Result<usize, TransportError> {
            Ok(data.len())
        }
    }
    let mut driver = LinkDriver::new(Endless, new_link(), MonoNs::ZERO);
    let state = driver.pump(ms(1)).unwrap();
    assert_eq!(state.inputs(), PeripheralInputs::DISCONNECTED);
    assert_eq!(driver.stats().bytes_rx, MAX_READ_PER_PUMP as u64);
    assert_eq!(driver.stats().read_budget_hits, 1);
}

#[test]
fn a_transport_that_over_reports_does_not_panic_the_driver() {
    struct Liar;
    impl Transport for Liar {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
            Ok(buf.len() + 100)
        }
        fn write(&mut self, data: &[u8]) -> Result<usize, TransportError> {
            Ok(data.len() + 100)
        }
    }
    let mut driver = LinkDriver::new(Liar, new_link(), MonoNs::ZERO);
    for t in 0..5 {
        let state = driver.pump(ms(t * 100)).unwrap();
        assert!(state.inputs().is_fail_safe());
        assert_eq!(driver.tx_backlog_len(), 0);
    }
}

#[test]
fn a_frame_that_started_to_leave_is_never_cut() {
    let mut transport = Scripted::new(Vec::new(), usize::MAX);
    // The transmitter takes 3 bytes of the first frame, then it is busy.
    transport.write_budget = 3;
    let mut driver = LinkDriver::new(transport, new_link(), MonoNs::ZERO);
    driver.pump(ms(0)).unwrap();
    assert_eq!(driver.transport().written.len(), 3);
    // Busy for 6 s: a heartbeat every 100 ms piles up far beyond the backlog limit.
    for k in 1..=60u64 {
        driver.set_host_state(if k % 2 == 0 {
            HostState::SessionActive
        } else {
            HostState::Paused
        });
        driver.pump(ms(k * 100)).unwrap();
        assert!(driver.tx_backlog_len() <= MAX_TX_BACKLOG);
    }
    assert!(driver.stats().tx_frames_dropped > 0);
    // The transmitter frees up: whatever reaches the node is a sequence of whole frames.
    driver.transport_mut().write_budget = usize::MAX;
    driver.pump(ms(6_100)).unwrap();
    assert_eq!(driver.tx_backlog_len(), 0);
    let written = driver.transport().written.clone();
    let mut d = StreamDecoder::<HostMessage>::new();
    let frames: Vec<_> = d.feed(&written).collect();
    assert!(frames.len() > 10);
    for f in &frames {
        assert!(f.is_ok(), "a frame was cut: {f:?}");
    }
    assert_eq!(d.pending_len(), 0, "nothing left half sent");
    // The frame whose head left first is complete: HELLO_REQ, seq 0.
    let first = frames[0].as_ref().unwrap();
    assert_eq!((first.seq, first.message), (0, HostMessage::HelloReq));
    assert_eq!(
        driver.stats().bytes_tx,
        written.len() as u64,
        "every byte taken is counted"
    );
}

#[test]
fn reconnection_through_into_parts_keeps_the_counters() {
    let (host_end, mut node_end) = MemoryTransport::pair(4096);
    let mut driver = LinkDriver::new(host_end, new_link(), MonoNs::ZERO);
    assert!(
        driver.events().is_empty(),
        "opening a new link has no events"
    );
    node_end.write(&wire(0, hello())).unwrap();
    node_end.write(&wire(1, status(20, CLUTCH))).unwrap();
    let state = driver.pump(ms(20)).unwrap();
    assert!(state.connected && state.clutch_pressed);

    // The node end goes away: the transport error closes the link at once.
    drop(node_end);
    let err = driver.pump(ms(30)).unwrap_err();
    assert!(matches!(err, TransportError::Closed));
    assert!(driver
        .events()
        .contains(&LinkEvent::Lost(LossCause::TransportClosed)));
    assert_eq!(driver.link().inputs(), PeripheralInputs::DISCONNECTED);
    assert_eq!(driver.next_deadline(), None);

    // Reconnect with a new transport and the same link.
    let mut out = LinkOutput::new();
    let (_old, link) = driver.into_parts(ms(40), &mut out);
    assert!(out.events.is_empty(), "already closed: nothing new");
    assert!(!link.is_open());
    let (host_end, mut node_end) = MemoryTransport::pair(4096);
    let mut driver = LinkDriver::new(host_end, link, ms(50));
    let state = driver.pump(ms(50)).unwrap();
    assert!(!state.connected, "safe until the first STATUS");
    assert_eq!(state.firmware, None, "identity is asked again");
    // HELLO_REQ and a heartbeat went out on the new transport.
    let mut buf = [0u8; 64];
    let n = node_end.read(&mut buf).unwrap();
    let mut d = StreamDecoder::<HostMessage>::new();
    let sent: Vec<HostMessage> = d.feed(&buf[..n]).map(|r| r.unwrap().message).collect();
    assert_eq!(
        sent,
        [
            HostMessage::HelloReq,
            HostMessage::HostHeartbeat(HostState::Idle)
        ]
    );
    // A node that booted again: its seq starts at 0 without counting an anomaly.
    node_end.write(&wire(0, hello())).unwrap();
    node_end.write(&wire(1, status(20, IDLE))).unwrap();
    let state = driver.pump(ms(70)).unwrap();
    assert!(state.connected);
    assert_eq!(state.counters.frames_ok, 4, "counters carried over");
    assert_eq!(state.counters.link_losses, 1);
    assert_eq!(state.counters.seq_anomalies + state.counters.frames_lost, 0);

    // Taking apart a connected driver is an immediate loss, reported in `out`.
    let mut out = LinkOutput::new();
    let (_t, link) = driver.into_parts(ms(80), &mut out);
    assert_eq!(out.events[0], LinkEvent::Lost(LossCause::TransportClosed));
    assert_eq!(link.inputs(), PeripheralInputs::DISCONNECTED);
    assert_eq!(link.counters().link_losses, 2);
}

#[test]
fn reopening_a_connected_link_reports_the_loss() {
    let (host_end, node_end) = MemoryTransport::pair(4096);
    let mut link = new_link();
    let mut out = LinkOutput::new();
    link.open(MonoNs::ZERO, &mut out);
    link.step(ms(10), &wire(0, status(10, CLUTCH)), &mut out);
    assert!(link.is_connected());
    // A driver built on a link that is still open reopens it: the loss is not hidden.
    let driver = LinkDriver::new(host_end, link, ms(20));
    assert_eq!(
        driver.events()[0],
        LinkEvent::Lost(LossCause::TransportClosed)
    );
    assert_eq!(driver.link().inputs(), PeripheralInputs::DISCONNECTED);
    node_end.close();
}
