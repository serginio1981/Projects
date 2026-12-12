//! Robustness with fixed seeds: random bytes do not make any decoder, the link or the
//! simulated node panic; the link state is always fail-safe and a valid contract document;
//! a single flipped bit in a raw frame is always rejected by the CRC, and a flipped bit on
//! the wire never prevents the next intact frame from being decoded.

mod common;

use common::*;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use starkpel_core::peripheral::{PeripheralSource, PeripheralState};
use starkpel_core::time::MonoNs;
use starkpel_hid::cobs;
use starkpel_hid::driver::LinkDriver;
use starkpel_hid::frame::{HostFrame, HostMessage, Inputs, NodeFrame, NodeMessage, RejectReason};
use starkpel_hid::link::{LinkConfig, LinkOutput, PeripheralLink};
use starkpel_hid::sim_node::{SimNode, SimNodeConfig};
use starkpel_hid::stream::StreamDecoder;
use starkpel_hid::transport::{MemoryTransport, Transport, TransportError};

/// Random bytes, with zeros more frequent than uniform so that short runs are common.
fn noise(rng: &mut ChaCha8Rng, len: usize) -> Vec<u8> {
    (0..len)
        .map(|_| if rng.gen_ratio(1, 12) { 0 } else { rng.gen() })
        .collect()
}

#[test]
fn random_bytes_never_panic_the_decoders() {
    let mut rng = ChaCha8Rng::seed_from_u64(0xB0B);
    let mut node_side = StreamDecoder::<NodeMessage>::new();
    let mut host_side = StreamDecoder::<HostMessage>::new();
    let mut buf = [0u8; 64];
    for _ in 0..20_000 {
        let len = rng.gen_range(0..64);
        let bytes = noise(&mut rng, len);
        let _ = node_side.feed(&bytes).count();
        let _ = host_side.feed(&bytes).count();
        let _ = NodeFrame::decode_raw(&bytes);
        let _ = HostFrame::decode_raw(&bytes);
        let _ = NodeFrame::decode_encoded(&bytes);
        let _ = cobs::decode(&bytes, &mut buf);
        let _ = cobs::decode(&bytes, &mut buf[..rng.gen_range(0..8)]);
        let _ = cobs::encode(&bytes, &mut buf[..rng.gen_range(0..64)]);
    }
}

#[test]
fn random_bytes_and_times_keep_the_link_fail_safe() {
    for seed in 0..8u64 {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let mut link = PeripheralLink::new(LinkConfig::new(PeripheralSource::Serial)).unwrap();
        let mut out = LinkOutput::new();
        let mut t = 0u64;
        link.open(MonoNs(t), &mut out);
        let mut seq = 0u16;
        let mut connected_steps = 0;
        for _ in 0..5_000 {
            out.clear();
            t += rng.gen_range(0..30_000_000);
            // Noise mixed with valid frames, so that the link also connects now and then.
            let len = rng.gen_range(0..40);
            let mut rx = noise(&mut rng, len);
            if rng.gen_bool(0.3) {
                rx.push(0);
                let inputs = Inputs::from_bits(rng.gen_range(0..8)).unwrap();
                rx.extend(wire(seq, status(t as u32, inputs)));
                seq = seq.wrapping_add(rng.gen_range(0..3));
            }
            match rng.gen_range(0..200) {
                0 => link.close(MonoNs(t), &mut out),
                1 => link.open(MonoNs(t), &mut out),
                // Time going back must be harmless.
                2 => {
                    link.step(MonoNs(t / 2), &rx, &mut out);
                }
                _ => {
                    link.step(MonoNs(t), &rx, &mut out);
                }
            }
            let state = link.state();
            assert!(state.inputs().is_fail_safe());
            connected_steps += usize::from(state.connected);
            if rng.gen_ratio(1, 50) {
                let json = serde_json::to_vec(&state).unwrap();
                let back: PeripheralState = starkpel_core::decode(&json).unwrap();
                assert_eq!(back, state);
            }
            assert!(out.tx.len() <= 64, "bounded output per call");
        }
        // Both sides of the rule were exercised.
        assert!(connected_steps > 100, "seed {seed}: {connected_steps}");
        assert!(connected_steps < 4_900, "seed {seed}: {connected_steps}");
        assert!(link.counters().frames_ok > 0);
    }
}

#[test]
fn random_bytes_through_the_driver_keep_it_fail_safe() {
    let mut rng = ChaCha8Rng::seed_from_u64(99);
    let (host_end, mut node_end) = MemoryTransport::pair(1024);
    let link = PeripheralLink::new(LinkConfig::new(PeripheralSource::Serial)).unwrap();
    let mut t = 0u64;
    let mut driver = LinkDriver::new(host_end, link, MonoNs(t));
    let mut sink = [0u8; 256];
    for k in 0..5_000u32 {
        t += rng.gen_range(0..20_000_000);
        let len = rng.gen_range(0..200);
        let mut bytes = noise(&mut rng, len);
        if k % 3 == 0 {
            bytes.push(0);
            bytes.extend(wire(k as u16, status(k, CLUTCH)));
        }
        // The node end may be full: what does not fit is simply lost.
        let _ = node_end.write(&bytes);
        // The node end reads only sometimes, so the host side meets a full channel.
        if rng.gen_bool(0.2) {
            while node_end.read(&mut sink).unwrap() > 0 {}
        }
        let state = driver.pump(MonoNs(t)).unwrap();
        assert!(state.inputs().is_fail_safe());
        assert!(driver.tx_backlog_len() <= 256);
    }
    node_end.close();
    assert_eq!(
        driver.pump(MonoNs(t + 1)).unwrap_err().to_string(),
        TransportError::Closed.to_string()
    );
    assert!(!driver.link().state().connected);
}

#[test]
fn random_bytes_never_panic_the_simulated_node() {
    let mut rng = ChaCha8Rng::seed_from_u64(77);
    let mut node = SimNode::boot(SimNodeConfig::default());
    for k in 0..20_000u32 {
        let len = rng.gen_range(0..100);
        node.receive(&noise(&mut rng, len));
        node.set_clutch(rng.gen_bool(0.5));
        node.set_aux(rng.gen_bool(0.1));
        node.set_stop_pressed(rng.gen_bool(0.05));
        if k % 997 == 0 {
            node.stall(rng.gen_range(0..100));
        }
        if k % 4_999 == 0 {
            node.reset(rng.gen_bool(0.5));
        }
        node.tick();
        // Whatever the node sends is valid for the host.
        let mut d = StreamDecoder::<NodeMessage>::new();
        for r in d.feed(&node.take_tx()) {
            r.unwrap();
        }
    }
    assert!(node.stats().rx_rejects.iter().sum::<u64>() > 0);
}

/// Node frames of the vectors plus random STATUS frames (fixed seed).
fn sample_frames(rng: &mut ChaCha8Rng) -> Vec<NodeFrame> {
    let v = vectors("pedal-frames.json");
    let mut frames: Vec<NodeFrame> = v["valid"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| str_of(c, "direction") == "node_to_host")
        .map(node_frame_from_fields)
        .collect();
    for _ in 0..300 {
        let inputs = Inputs::from_bits(rng.gen_range(0..8)).unwrap();
        frames.push(NodeFrame::new(rng.gen(), status(rng.gen(), inputs)));
    }
    frames
}

/// CRC-16/CCITT-FALSE detects every single-bit error: a raw frame with one flipped bit,
/// correctly framed with COBS, is always rejected as `crc_mismatch` (the CRC is checked
/// before version, type and length).
#[test]
fn a_single_flipped_bit_in_the_raw_frame_is_always_rejected() {
    let mut rng = ChaCha8Rng::seed_from_u64(5);
    let mut flips = 0;
    for f in sample_frames(&mut rng) {
        let raw = f.encode_raw();
        let raw = raw.as_bytes();
        for i in 0..raw.len() {
            for bit in 0..8 {
                let mut corrupted = raw.to_vec();
                corrupted[i] ^= 1 << bit;
                let mut wire = cobs::encode_to_vec(&corrupted);
                wire.push(0);
                let mut d = StreamDecoder::<NodeMessage>::new();
                let results: Vec<_> = d.feed(&wire).collect();
                assert_eq!(results.len(), 1);
                let err = results[0].as_ref().unwrap_err();
                assert_eq!(
                    err.reason(),
                    RejectReason::CrcMismatch,
                    "byte {i} bit {bit}"
                );
                flips += 1;
            }
        }
    }
    assert!(flips > 30_000);
}

/// A flipped bit on the wire (also in COBS code bytes or turning a byte into a delimiter)
/// does not panic, and the decoder recovers: the next intact frame is decoded.
#[test]
fn a_single_flipped_bit_on_the_wire_does_not_break_the_next_frame() {
    let mut rng = ChaCha8Rng::seed_from_u64(6);
    let next = NodeFrame::new(7, status(1234, IDLE));
    let next_wire = next.encode_wire();
    for f in sample_frames(&mut rng) {
        let wire = f.encode_wire();
        let bytes = wire.as_bytes();
        // The final delimiter is left intact: losing it glues two frames, a case covered
        // by the overflow and length checks.
        for i in 0..bytes.len() - 1 {
            for bit in 0..8 {
                let mut stream = bytes.to_vec();
                stream[i] ^= 1 << bit;
                stream.extend_from_slice(next_wire.as_bytes());
                let mut d = StreamDecoder::<NodeMessage>::new();
                let results: Vec<_> = d.feed(&stream).collect();
                assert_eq!(results.last(), Some(&Ok(next)), "byte {i} bit {bit}");
                assert_eq!(d.pending_len(), 0);
            }
        }
    }
}
