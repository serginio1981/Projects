//! `StreamDecoder` with streams cut at random points (fixed seeds), garbage between frames,
//! frames glued back to back, a receiver that starts in the middle of a frame and a stream
//! without delimiters (bounded memory).

mod common;

use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use starkpel_core::peripheral::PeripheralFirmware;
use starkpel_hid::frame::{
    led_from_code, Event, EventCode, Flags, FrameError, Inputs, NodeFrame, NodeMessage,
    RejectReason, Status, MAX_ENCODED_LEN,
};
use starkpel_hid::stream::StreamDecoder;

fn random_frame(rng: &mut ChaCha8Rng) -> NodeFrame {
    let message = match rng.gen_range(0..3) {
        0 => NodeMessage::Status(Status {
            uptime_ms: rng.gen(),
            inputs: Inputs::from_bits(rng.gen_range(0..8)).unwrap(),
            flags: Flags::from_bits(rng.gen_range(0..4)).unwrap(),
            led_state: led_from_code(rng.gen_range(0..4)).unwrap(),
        }),
        1 => NodeMessage::Event(Event {
            uptime_ms: rng.gen(),
            code: EventCode::from_code(rng.gen_range(1..8)).unwrap(),
            inputs: Inputs::from_bits(rng.gen_range(0..8)).unwrap(),
            flags: Flags::from_bits(rng.gen_range(0..4)).unwrap(),
        }),
        _ => NodeMessage::Hello(PeripheralFirmware {
            fw_major: rng.gen(),
            fw_minor: rng.gen(),
            fw_patch: rng.gen(),
            hw_rev: rng.gen(),
            device_serial: rng.gen(),
        }),
    };
    NodeFrame::new(rng.gen(), message)
}

/// Feeds `bytes` in random pieces of 1..=max bytes.
fn feed_in_pieces(
    d: &mut StreamDecoder<NodeMessage>,
    bytes: &[u8],
    rng: &mut ChaCha8Rng,
    max: usize,
) -> Vec<Result<NodeFrame, FrameError>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let n = rng.gen_range(1..=max).min(bytes.len() - at);
        out.extend(d.feed(&bytes[at..at + n]));
        assert!(d.pending_len() <= MAX_ENCODED_LEN);
        at += n;
    }
    out
}

#[test]
fn glued_frames_in_random_pieces() {
    for seed in 0..20u64 {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let frames: Vec<NodeFrame> = (0..300).map(|_| random_frame(&mut rng)).collect();
        let bytes: Vec<u8> = frames
            .iter()
            .flat_map(|f| f.encode_wire().as_bytes().to_vec())
            .collect();
        for max in [1, 3, 16, 64, 1000] {
            let mut d = StreamDecoder::new();
            let got = feed_in_pieces(&mut d, &bytes, &mut rng, max);
            let expected: Vec<Result<NodeFrame, FrameError>> =
                frames.iter().copied().map(Ok).collect();
            assert_eq!(got, expected, "seed {seed}, pieces up to {max}");
            assert_eq!(d.pending_len(), 0);
        }
    }
}

#[test]
fn garbage_between_frames_loses_no_frame() {
    for seed in 100..120u64 {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let mut frames = Vec::new();
        let mut bytes = Vec::new();
        let mut garbage_runs = 0usize;
        for _ in 0..200 {
            if rng.gen_bool(0.5) {
                // Garbage of any value (zeros included), closed by a delimiter so that it
                // cannot glue itself to the next frame.
                let len = rng.gen_range(0..80);
                bytes.extend((0..len).map(|_| rng.gen::<u8>()));
                bytes.push(0);
                garbage_runs += 1;
            }
            let f = random_frame(&mut rng);
            bytes.extend_from_slice(f.encode_wire().as_bytes());
            frames.push(f);
        }
        let mut d = StreamDecoder::new();
        let got = feed_in_pieces(&mut d, &bytes, &mut rng, 40);
        let ok: Vec<NodeFrame> = got.iter().filter_map(|r| r.ok()).collect();
        assert_eq!(ok, frames, "seed {seed}");
        let rejects = got.iter().filter(|r| r.is_err()).count();
        // Each garbage byte can close at most one run, and each run is reported at most once.
        assert!(rejects <= bytes.iter().filter(|&&b| b == 0).count() - frames.len());
        assert!(garbage_runs > 50);
    }
}

#[test]
fn receiver_starting_in_the_middle_of_a_frame_resynchronises() {
    let mut rng = ChaCha8Rng::seed_from_u64(7);
    let frames: Vec<NodeFrame> = (0..5).map(|_| random_frame(&mut rng)).collect();
    let bytes: Vec<u8> = frames
        .iter()
        .flat_map(|f| f.encode_wire().as_bytes().to_vec())
        .collect();
    let first_len = frames[0].encode_wire().as_bytes().len();
    for skip in 0..first_len {
        let mut d = StreamDecoder::new();
        let got: Vec<_> = d.feed(&bytes[skip..]).collect();
        let ok: Vec<NodeFrame> = got.iter().filter_map(|r| r.ok()).collect();
        if skip == 0 {
            assert_eq!(ok, frames);
            assert_eq!(got.len(), frames.len());
        } else {
            // The fragment is rejected (or ignored when only the delimiter is left).
            assert_eq!(ok, frames[1..], "skip {skip}");
            let fragment_results = got.len() - ok.len();
            assert_eq!(
                fragment_results,
                usize::from(skip < first_len - 1),
                "skip {skip}"
            );
        }
    }
}

#[test]
fn a_stream_without_delimiters_cannot_grow_the_buffer() {
    assert!(
        std::mem::size_of::<StreamDecoder<NodeMessage>>() <= MAX_ENCODED_LEN + 32,
        "the decoder is a fixed-size value"
    );
    let mut rng = ChaCha8Rng::seed_from_u64(42);
    let mut d = StreamDecoder::<NodeMessage>::new();
    let mut chunk = [0u8; 4096];
    let mut fed = 0usize;
    while fed < 1 << 20 {
        for b in chunk.iter_mut() {
            *b = rng.gen_range(1..=255);
        }
        assert_eq!(
            d.feed(&chunk).count(),
            0,
            "nothing is reported without a delimiter"
        );
        assert!(d.pending_len() <= MAX_ENCODED_LEN);
        assert!(d.is_discarding());
        fed += chunk.len();
    }
    let results: Vec<_> = d.feed(&[0]).collect();
    assert_eq!(results.len(), 1);
    match results[0] {
        Err(FrameError::Overflow { len }) => assert_eq!(len, fed),
        ref other => panic!("{other:?}"),
    }
    assert_eq!(results[0].unwrap_err().reason(), RejectReason::Overflow);
    // And the next frame is accepted.
    let f = random_frame(&mut rng);
    let after: Vec<_> = d.feed(f.encode_wire().as_bytes()).collect();
    assert_eq!(after, vec![Ok(f)]);
}

#[test]
fn reset_forgets_a_partial_frame() {
    let mut rng = ChaCha8Rng::seed_from_u64(3);
    let f = random_frame(&mut rng);
    let wire = f.encode_wire();
    let mut d = StreamDecoder::<NodeMessage>::new();
    assert_eq!(d.feed(&wire.as_bytes()[..5]).count(), 0);
    d.reset();
    assert_eq!(d.pending_len(), 0);
    let got: Vec<_> = d.feed(wire.as_bytes()).collect();
    assert_eq!(got, vec![Ok(f)]);
}
