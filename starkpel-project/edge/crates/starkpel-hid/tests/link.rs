//! `PeripheralLink`: safe initial state, loss and recovery, the exact 100 ms threshold,
//! `seq` wrap, `uptime_ms` going back (node restart), heartbeat and `HELLO_REQ` cadence, and
//! an `EVENT` of the stop taking effect without waiting for `STATUS`.

mod common;

use std::time::Duration;

use common::*;
use starkpel_core::peripheral::{PeripheralInputs, PeripheralSource, PeripheralState};
use starkpel_core::time::MonoNs;
use starkpel_hid::frame::{EventCode, HostFrame, HostMessage, HostState, Inputs, RejectReason};
use starkpel_hid::link::{
    InputLatches, LinkConfig, LinkEvent, LinkOutput, LossCause, PeripheralLink, STATUS_TIMEOUT,
};
use starkpel_hid::stream::StreamDecoder;

fn ms(v: u64) -> MonoNs {
    MonoNs::from_millis(v)
}

fn new_link() -> PeripheralLink {
    PeripheralLink::new(LinkConfig::new(PeripheralSource::Serial)).unwrap()
}

fn opened(at: MonoNs) -> (PeripheralLink, LinkOutput) {
    let mut link = new_link();
    let mut out = LinkOutput::new();
    link.open(at, &mut out);
    (link, out)
}

/// The state must always be a valid `peripheral-state` document.
fn assert_contract_valid(state: &PeripheralState) {
    let json = serde_json::to_vec(state).unwrap();
    let back: PeripheralState = starkpel_core::decode(&json)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&json)));
    assert_eq!(&back, state);
}

fn host_frames(bytes: &[u8]) -> Vec<HostFrame> {
    let mut d = StreamDecoder::<HostMessage>::new();
    d.feed(bytes).map(|r| r.unwrap()).collect()
}

fn connected(inputs: Inputs) -> PeripheralInputs {
    inputs.connected()
}

#[test]
fn initial_state_is_the_safe_one_before_and_after_opening() {
    let link = new_link();
    let state = link.state();
    assert_eq!(state.inputs(), PeripheralInputs::DISCONNECTED);
    assert_eq!(state.firmware, None);
    assert_eq!(state.led_state, None);
    assert_eq!(state.last_seq, None);
    assert_eq!(state.last_uptime_ms, None);
    assert_eq!(state.source, PeripheralSource::Serial);
    assert!(!link.is_open());
    assert_eq!(link.next_deadline(), None);
    assert_contract_valid(&state);

    let (mut link, mut out) = opened(ms(5));
    assert!(link.is_open());
    // HELLO_REQ and HOST_HEARTBEAT at once, with consecutive seq.
    let sent = host_frames(&out.tx);
    assert_eq!(
        sent,
        vec![
            HostFrame::new(0, HostMessage::HelloReq),
            HostFrame::new(1, HostMessage::HostHeartbeat(HostState::Idle)),
        ]
    );
    out.clear();
    let state = link.step(ms(6), &[], &mut out);
    assert_eq!(state.inputs(), PeripheralInputs::DISCONNECTED);
    assert_eq!(state.t_ns, ms(6).as_nanos());
    // HELLO and EVENT before the first STATUS do not connect, and the EVENT is not applied.
    let mut rx = wire(0, hello());
    rx.extend(wire(1, event(1, EventCode::StopReleased, IDLE)));
    let state = link.step(ms(7), &rx, &mut out);
    assert_eq!(state.inputs(), PeripheralInputs::DISCONNECTED);
    assert!(state.firmware.is_some());
    assert!(out
        .events
        .iter()
        .any(|e| matches!(e, LinkEvent::NodeEvent { applied: false, .. })));
    assert_eq!(state.counters.frames_ok, 2);
    assert_eq!(state.counters.link_losses, 0);
    assert_contract_valid(&state);
}

#[test]
fn the_100_ms_threshold_is_exact() {
    for (silence_ns, lost) in [
        (ms(99).as_nanos(), false),
        (ms(100).as_nanos(), false),
        (ms(100).as_nanos() + 1, true),
        (ms(101).as_nanos(), true),
    ] {
        let (mut link, mut out) = opened(ms(0));
        let t0 = ms(10);
        link.step(t0, &wire(0, status(0, CLUTCH)), &mut out);
        assert!(link.is_connected());
        out.clear();
        let state = link.step(t0.saturating_add_nanos(silence_ns), &[], &mut out);
        assert_eq!(!state.connected, lost, "silence {silence_ns} ns");
        if lost {
            assert_eq!(state.inputs(), PeripheralInputs::DISCONNECTED);
            assert_eq!(state.counters.link_losses, 1);
            assert_eq!(
                out.events[0],
                LinkEvent::Lost(LossCause::StatusTimeout { last_status: t0 })
            );
            assert!(matches!(out.events[1], LinkEvent::InputsChanged { .. }));
        } else {
            assert_eq!(state.inputs(), connected(CLUTCH));
            assert!(out.events.is_empty());
        }
        assert_contract_valid(&state);
    }
    assert_eq!(STATUS_TIMEOUT, Duration::from_millis(100));
}

#[test]
fn loss_and_recovery() {
    let (mut link, mut out) = opened(ms(0));
    let mut seq = 0u16;
    let mut t = 0u64;
    // Healthy: STATUS every 20 ms with the clutch held.
    for _ in 0..10 {
        t += 20;
        link.step(ms(t), &wire(seq, status(t as u32, CLUTCH)), &mut out);
        seq += 1;
        assert_eq!(link.inputs(), connected(CLUTCH));
    }
    assert_eq!(link.counters().link_losses, 0);
    out.clear();
    // Silence: lost 101 ms after the last STATUS, not before.
    let last = t;
    for dt in 1..=100 {
        link.step(ms(last + dt), &[], &mut out);
        assert!(link.is_connected(), "{dt} ms of silence");
    }
    link.step(ms(last + 101), &[], &mut out);
    assert!(!link.is_connected());
    assert_eq!(link.inputs(), PeripheralInputs::DISCONNECTED);
    assert_eq!(
        out.events,
        vec![
            LinkEvent::Lost(LossCause::StatusTimeout {
                last_status: ms(last)
            }),
            LinkEvent::InputsChanged {
                previous: connected(CLUTCH),
                current: PeripheralInputs::DISCONNECTED
            }
        ]
    );
    // While lost an EVENT is counted but changes nothing.
    out.clear();
    let ok_before = link.counters().frames_ok;
    link.step(
        ms(last + 150),
        &wire(seq, event(150, EventCode::ClutchUp, IDLE)),
        &mut out,
    );
    seq += 1;
    assert_eq!(link.inputs(), PeripheralInputs::DISCONNECTED);
    assert_eq!(link.counters().frames_ok, ok_before + 1);
    assert!(matches!(
        out.events.as_slice(),
        [LinkEvent::NodeEvent { applied: false, .. }]
    ));
    // The next STATUS reconnects with its inputs.
    out.clear();
    let state = link.step(ms(last + 160), &wire(seq, status(160, IDLE)), &mut out);
    assert!(state.connected);
    assert_eq!(state.inputs(), connected(IDLE));
    assert_eq!(out.events[0], LinkEvent::Connected);
    assert_eq!(state.counters.link_losses, 1);
    assert_contract_valid(&state);
}

#[test]
fn a_late_status_first_lets_the_link_be_declared_lost() {
    let (mut link, mut out) = opened(ms(0));
    link.step(ms(10), &wire(0, status(0, IDLE)), &mut out);
    out.clear();
    // Delivered 150 ms later: stamped at reception, the deadline was already past.
    let state = link.step(ms(160), &wire(1, status(20, IDLE)), &mut out);
    assert!(state.connected);
    assert_eq!(state.counters.link_losses, 1);
    assert!(matches!(out.events[0], LinkEvent::Lost(_)));
    assert!(out.events.contains(&LinkEvent::Connected));
}

#[test]
fn rejected_frames_and_events_do_not_renew_the_deadline() {
    let (mut link, mut out) = opened(ms(0));
    link.step(ms(0), &wire(0, status(0, IDLE)), &mut out);
    // A corrupted STATUS (one payload byte flipped) and a valid EVENT.
    let mut bad = wire(1, status(20, CLUTCH));
    bad[6] ^= 0x01;
    link.step(ms(50), &bad, &mut out);
    link.step(
        ms(60),
        &wire(2, event(60, EventCode::ClutchDown, CLUTCH)),
        &mut out,
    );
    assert_eq!(
        link.inputs(),
        connected(CLUTCH),
        "the EVENT applies while connected"
    );
    assert_eq!(link.counters().crc_errors + link.counters().cobs_errors, 1);
    link.step(ms(100), &[], &mut out);
    assert!(link.is_connected());
    let state = link.step(ms(101), &[], &mut out);
    assert!(!state.connected, "only STATUS renews the deadline");
}

#[test]
fn unknown_protocol_version_is_a_lost_peripheral() {
    let (mut link, mut out) = opened(ms(0));
    for k in 0..20u64 {
        // A version 2 STATUS with a valid CRC.
        let mut raw = starkpel_hid::frame::NodeFrame::new(k as u16, status(0, IDLE))
            .encode_raw()
            .as_bytes()
            .to_vec();
        raw[0] = 2;
        let n = raw.len();
        let crc = starkpel_hid::crc16::crc16(&raw[..n - 2]);
        raw[n - 2..].copy_from_slice(&crc.to_le_bytes());
        let mut bytes = starkpel_hid::cobs::encode_to_vec(&raw);
        bytes.push(0);
        let state = link.step(ms(k * 20), &bytes, &mut out);
        assert_eq!(state.inputs(), PeripheralInputs::DISCONNECTED);
    }
    assert_eq!(link.counters().version_errors, 20);
    assert_eq!(link.counters().frames_ok, 0);
}

#[test]
fn seq_wrap_and_loss_across_the_wrap() {
    let (mut link, mut out) = opened(ms(0));
    let mut t = 0;
    for seq in [65_533u16, 65_534, 65_535, 0, 1, 2] {
        t += 20;
        link.step(ms(t), &wire(seq, status(t as u32, IDLE)), &mut out);
    }
    assert_eq!(link.counters().frames_lost, 0);
    assert_eq!(link.counters().seq_anomalies, 0);
    // 2 -> 5: frames 3 and 4 are missing.
    out.clear();
    link.step(ms(t + 20), &wire(5, status(0, IDLE)), &mut out);
    assert_eq!(link.counters().frames_lost, 2);
    assert!(out
        .events
        .contains(&LinkEvent::FramesLost { count: 2, seq: 5 }));
    link.step(ms(t + 40), &wire(4, status(0, IDLE)), &mut out);
    assert_eq!(link.counters().seq_anomalies, 1);
    assert_eq!(link.state().last_seq, Some(4));
}

#[test]
fn uptime_going_back_and_node_restart() {
    let (mut link, mut out) = opened(ms(0));
    link.step(ms(0), &wire(10, status(5_000, CLUTCH)), &mut out);
    // uptime_ms decreases without HELLO: not interpreted as a restart, nothing counted.
    out.clear();
    let state = link.step(ms(20), &wire(11, status(20, CLUTCH)), &mut out);
    assert!(state.connected);
    assert_eq!(state.last_uptime_ms, Some(20));
    assert_eq!(state.counters.seq_anomalies + state.counters.frames_lost, 0);
    assert_eq!(state.inputs(), connected(CLUTCH));
    assert!(out.events.is_empty(), "{:?}", out.events);

    // The node restarts: HELLO (seq 0), EVENT boot (seq 1, stop asserted), STATUS (seq 2).
    out.clear();
    let mut rx = wire(0, hello());
    rx.extend(wire(1, event(1, EventCode::Boot, STOP)));
    let state = link.step(ms(30), &rx, &mut out);
    assert!(
        state.stop_asserted,
        "the boot EVENT asserts the stop at once"
    );
    assert!(!state.clutch_pressed);
    assert_eq!(
        state.counters.seq_anomalies, 0,
        "HELLO restarts the seq tracking"
    );
    assert_eq!(state.counters.frames_lost, 0);
    assert_eq!(state.firmware.unwrap().device_serial, 0xDEAD_BEEF);
    let state = link.step(ms(40), &wire(2, status(21, STOP)), &mut out);
    assert_eq!(state.counters.seq_anomalies + state.counters.frames_lost, 0);
    assert_eq!(state.last_seq, Some(2));
    assert_contract_valid(&state);
}

#[test]
fn heartbeat_cadence() {
    // A caller that steps every millisecond: one heartbeat every 100 ms exactly.
    let (mut link, mut out) = opened(ms(0));
    let mut sent_at = vec![0u64];
    out.clear();
    for t in 1..=2_000 {
        link.step(ms(t), &[], &mut out);
        for f in host_frames(&out.tx) {
            if matches!(f.message, HostMessage::HostHeartbeat(_)) {
                sent_at.push(t);
            }
        }
        out.clear();
    }
    assert_eq!(sent_at, (0..=20).map(|k| k * 100).collect::<Vec<u64>>());

    // A caller that steps every 37 ms: never more than 200 ms between heartbeats (>= 5 Hz).
    let (mut link, mut out) = opened(ms(0));
    out.clear();
    let mut last = 0u64;
    let mut count = 0;
    for k in 1..=100u64 {
        let t = k * 37;
        link.step(ms(t), &[], &mut out);
        if host_frames(&out.tx)
            .iter()
            .any(|f| matches!(f.message, HostMessage::HostHeartbeat(_)))
        {
            assert!(t - last <= 137, "{} ms between heartbeats", t - last);
            last = t;
            count += 1;
        }
        out.clear();
    }
    assert!(count >= 30);

    // A caller that was away for 450 ms sends one heartbeat, not a burst, and keeps going.
    let (mut link, mut out) = opened(ms(0));
    out.clear();
    link.step(ms(450), &[], &mut out);
    let beats = host_frames(&out.tx)
        .iter()
        .filter(|f| matches!(f.message, HostMessage::HostHeartbeat(_)))
        .count();
    assert_eq!(beats, 1);
    assert_eq!(link.next_deadline(), Some(ms(550)));
}

#[test]
fn host_state_changes_are_sent_at_once() {
    let (mut link, mut out) = opened(ms(0));
    out.clear();
    link.step(ms(10), &[], &mut out);
    assert!(out.tx.is_empty());
    link.set_host_state(HostState::from_supervisor(
        starkpel_core::common::SupervisorState::Active,
    ));
    assert_eq!(link.next_deadline(), Some(ms(10)), "due now");
    link.step(ms(11), &[], &mut out);
    let sent = host_frames(&out.tx);
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].message,
        HostMessage::HostHeartbeat(HostState::SessionActive)
    );
    assert_eq!(sent[0].seq, 2, "one seq counter for every frame type");
    // The period restarts from the change.
    assert_eq!(link.next_deadline(), Some(ms(111)));
    // Setting the same state again sends nothing extra.
    out.clear();
    link.set_host_state(HostState::SessionActive);
    link.step(ms(12), &[], &mut out);
    assert!(out.tx.is_empty());
}

#[test]
fn hello_req_is_repeated_every_second_until_a_hello_arrives() {
    let (mut link, mut out) = opened(ms(0));
    let mut req_at = Vec::new();
    for t in 0..=3_500u64 {
        let rx = if t == 2_500 {
            wire(0, hello())
        } else {
            Vec::new()
        };
        link.step(ms(t), &rx, &mut out);
        for f in host_frames(&out.tx) {
            if f.message == HostMessage::HelloReq {
                req_at.push(t);
            }
        }
        out.clear();
    }
    assert_eq!(req_at, [0, 1_000, 2_000]);
    assert_eq!(link.firmware().unwrap().fw_major, 1);
}

#[test]
fn a_stop_event_takes_effect_without_waiting_for_status() {
    let (mut link, mut out) = opened(ms(0));
    link.step(ms(0), &wire(0, status(0, CLUTCH)), &mut out);
    link.take_latches();
    out.clear();
    let stop_with_clutch = Inputs::new(true, true, false);
    let state = link.step(
        ms(3),
        &wire(1, event(3, EventCode::StopAsserted, stop_with_clutch)),
        &mut out,
    );
    assert!(state.stop_asserted);
    assert!(state.clutch_pressed);
    assert_eq!(
        out.events,
        vec![
            LinkEvent::InputsChanged {
                previous: connected(CLUTCH),
                current: connected(stop_with_clutch)
            },
            LinkEvent::NodeEvent {
                event: starkpel_hid::frame::Event {
                    uptime_ms: 3,
                    code: EventCode::StopAsserted,
                    inputs: stop_with_clutch,
                    flags: starkpel_hid::frame::Flags::default()
                },
                applied: true
            }
        ]
    );
}

#[test]
fn latches_keep_a_stop_and_an_aux_press_shorter_than_a_read() {
    let (mut link, mut out) = opened(ms(0));
    assert_eq!(
        link.take_latches(),
        InputLatches {
            stop: true,
            aux: false
        },
        "the initial state is the lost one"
    );
    link.step(ms(0), &wire(0, status(0, IDLE)), &mut out);
    link.take_latches();
    // Stop asserted and released, aux pressed and released, all between two reads.
    let aux = Inputs::new(false, false, true);
    let mut rx = wire(1, event(1, EventCode::StopAsserted, STOP));
    rx.extend(wire(2, event(2, EventCode::StopReleased, IDLE)));
    rx.extend(wire(3, event(3, EventCode::AuxDown, aux)));
    rx.extend(wire(4, event(4, EventCode::AuxUp, IDLE)));
    let state = link.step(ms(5), &rx, &mut out);
    assert_eq!(state.inputs(), connected(IDLE));
    assert_eq!(
        link.take_latches(),
        InputLatches {
            stop: true,
            aux: true
        }
    );
    assert_eq!(link.take_latches(), InputLatches::default());
}

#[test]
fn closing_the_transport_is_an_immediate_loss() {
    let (mut link, mut out) = opened(ms(0));
    link.step(ms(0), &wire(0, status(0, CLUTCH)), &mut out);
    out.clear();
    link.close(ms(1), &mut out);
    assert!(!link.is_open());
    assert_eq!(link.inputs(), PeripheralInputs::DISCONNECTED);
    assert_eq!(out.events[0], LinkEvent::Lost(LossCause::TransportClosed));
    assert_eq!(link.counters().link_losses, 1);
    // Bytes while closed are ignored, nothing is sent.
    out.clear();
    link.step(ms(2), &wire(1, status(20, CLUTCH)), &mut out);
    assert!(out.tx.is_empty());
    assert_eq!(link.inputs(), PeripheralInputs::DISCONNECTED);
    // Reopening forgets the identity and starts again; counters are kept.
    link.step(ms(3), &wire(1, hello()), &mut out);
    link.open(ms(4), &mut out);
    assert_eq!(link.firmware(), None);
    assert_eq!(link.state().last_seq, None);
    assert_eq!(link.counters().frames_ok, 1);
}

#[test]
fn next_deadline_covers_the_loss_instant() {
    let (mut link, mut out) = opened(ms(0));
    link.step(ms(50), &wire(0, status(0, IDLE)), &mut out);
    // Heartbeat due at 100 ms, HELLO_REQ at 1000 ms, loss at 150 ms + 1 ns.
    assert_eq!(link.next_deadline(), Some(ms(100)));
    link.step(ms(100), &[], &mut out);
    assert_eq!(link.next_deadline(), Some(ms(150).saturating_add_nanos(1)));
    let state = link.step(ms(150).saturating_add_nanos(1), &[], &mut out);
    assert!(!state.connected);
}

#[test]
fn every_reject_reason_has_its_counter() {
    let (mut link, mut out) = opened(ms(0));
    // overflow
    let mut rx = vec![0x11u8; 40];
    rx.push(0);
    // cobs_error: a block longer than the frame
    rx.extend([0x05, 0x11, 0x22, 0x00]);
    // too_short
    rx.extend([0x02, 0x01, 0x00]);
    link.step(ms(1), &rx, &mut out);
    let c = *link.counters();
    assert_eq!(c.length_errors, 2);
    assert_eq!(c.cobs_errors, 1);
    let reasons: Vec<RejectReason> = out
        .events
        .iter()
        .filter_map(|e| match e {
            LinkEvent::Rejected(err) => Some(err.reason()),
            _ => None,
        })
        .collect();
    assert_eq!(
        reasons,
        [
            RejectReason::Overflow,
            RejectReason::CobsError,
            RejectReason::TooShort
        ]
    );
    // A HELLO_REQ echoed back (host-to-node type) is unknown_type for the host.
    let echo = HostFrame::new(0, HostMessage::HelloReq).encode_wire();
    link.step(ms(2), echo.as_bytes(), &mut out);
    assert_eq!(link.counters().type_errors, 1);
}

#[test]
fn reopening_restarts_the_seq_tracking() {
    // The node seen after a reopen may be another one, or the same one much later: its
    // first frame starts the tracking again (section 6), whatever its seq.
    let (mut link, mut out) = opened(ms(0));
    link.step(ms(10), &wire(100, status(10, IDLE)), &mut out);
    link.close(ms(20), &mut out);
    link.open(ms(30), &mut out);
    let state = link.step(ms(40), &wire(5, status(40, IDLE)), &mut out);
    assert!(state.connected);
    assert_eq!(state.counters.frames_lost, 0);
    assert_eq!(state.counters.seq_anomalies, 0);
    let state = link.step(ms(60), &wire(7, status(60, IDLE)), &mut out);
    assert_eq!(state.counters.frames_lost, 1, "tracking continues from 5");
}

#[test]
fn flags_follow_the_last_accepted_status_or_event() {
    use starkpel_hid::frame::{Event, Flags, NodeMessage};
    let (mut link, mut out) = opened(ms(0));
    let state = link.step(ms(10), &wire(0, status(10, IDLE)), &mut out);
    assert!(!state.flags.watchdog_reset && !state.flags.host_timeout);
    // An EVENT carries flags too (peripheral-state: "last accepted STATUS or EVENT").
    let ev = NodeMessage::Event(Event {
        uptime_ms: 12,
        code: EventCode::ClutchDown,
        inputs: CLUTCH,
        flags: Flags::new(true, true),
    });
    let state = link.step(ms(12), &wire(1, ev), &mut out);
    assert!(state.flags.watchdog_reset && state.flags.host_timeout);
    assert_eq!(state.last_uptime_ms, Some(12));
    // led_state only comes with STATUS.
    assert_eq!(
        state.led_state,
        Some(starkpel_core::peripheral::LedState::Idle)
    );
    let state = link.step(ms(30), &wire(2, status(30, CLUTCH)), &mut out);
    assert!(!state.flags.watchdog_reset && !state.flags.host_timeout);
    // A rejected frame does not touch them.
    let ev = NodeMessage::Event(Event {
        uptime_ms: 31,
        code: EventCode::ClutchUp,
        inputs: IDLE,
        flags: Flags::new(true, false),
    });
    let mut bad = wire(3, ev);
    bad[3] ^= 0x40;
    let state = link.step(ms(31), &bad, &mut out);
    assert!(!state.flags.watchdog_reset);
    assert_eq!(state.inputs(), connected(CLUTCH));
}
