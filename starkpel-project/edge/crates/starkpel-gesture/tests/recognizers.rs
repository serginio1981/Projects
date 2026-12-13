//! Recognizers through the engine: no flicker under noise, exact dwell, start/end pairing in
//! random sequences with tracking losses, and contract validity of every event.

mod common;

use common::*;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use starkpel_core::common::Tool;
use starkpel_core::gesture_event::{GestureEndReason, GestureKind, GesturePhase};
use starkpel_core::hand::Handedness;
use starkpel_core::synth_hand::PoseKind;
use starkpel_gesture::{GestureConfig, OneEuroParams, RecognizerConfig};

fn starts(events: &[starkpel_core::gesture_event::GestureEvent], kind: GestureKind) -> usize {
    events
        .iter()
        .filter(|e| e.phase == GesturePhase::Start && e.gesture() == kind)
        .count()
}

#[test]
fn interpolated_transitions_with_noise_do_not_flicker() {
    let validator = gesture_event_validator();
    for seed in [1u64, 2, 3] {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let mut s = Session::with_defaults();
        s.peripheral = CLUTCH;
        let hand = Handedness::Right;
        let at = |w: f32, rng: &mut ChaCha8Rng| {
            noisy(
                &blend(PoseKind::Open, PoseKind::Pinch, w, hand, RIGHT_PALM),
                rng,
                0.0015,
            )
        };
        for _ in 0..120 {
            let h = at(0.0, &mut rng);
            s.step(vec![h]);
        }
        let cycles = 12;
        for _ in 0..cycles {
            for k in 0..30 {
                let h = at(k as f32 / 29.0, &mut rng);
                s.step(vec![h]);
            }
            for _ in 0..60 {
                let h = at(1.0, &mut rng);
                s.step(vec![h]);
            }
            for k in 0..30 {
                let h = at(1.0 - k as f32 / 29.0, &mut rng);
                s.step(vec![h]);
            }
            for _ in 0..60 {
                let h = at(0.0, &mut rng);
                s.step(vec![h]);
            }
        }
        let events = s.events();
        assert_eq!(starts(&events, GestureKind::Pinch), cycles, "seed {seed}");
        assert_eq!(
            starts(&events, GestureKind::OpenPalm),
            cycles + 1,
            "seed {seed}"
        );
        assert_eq!(starts(&events, GestureKind::FlatHand), 0);
        assert_eq!(starts(&events, GestureKind::Grab), 0);
        assert_eq!(starts(&events, GestureKind::Point), 0);
        assert_eq!(
            assert_paired(&events),
            1,
            "the last open palm is still active"
        );
        assert_events_valid(&validator, &events);
    }
}

/// A near-transparent filter so that the recognizer sees the poses as given.
fn raw_config() -> GestureConfig {
    GestureConfig {
        filter: OneEuroParams {
            min_cutoff_hz: 1e4,
            beta: 0.0,
            d_cutoff_hz: 1.0,
        },
        ..GestureConfig::default()
    }
}

#[test]
fn dwell_is_respected_exactly() {
    let config = raw_config();
    let rc: RecognizerConfig = config.recognizers;
    let hand = Handedness::Right;
    for held in 1..=6u64 {
        let mut s = Session::new(config);
        // Neutral pose until tracked.
        s.hold(
            &[blend(
                PoseKind::Open,
                PoseKind::Pinch,
                0.5,
                hand,
                RIGHT_PALM,
            )],
            60,
        );
        // Approach the pinch gradually (plausible speed) until the entry condition holds.
        let mut w = 0.5;
        let mut first_enter = None;
        while first_enter.is_none() {
            w = (w + 0.1f32).min(1.0);
            s.step(vec![blend(
                PoseKind::Open,
                PoseKind::Pinch,
                w,
                hand,
                RIGHT_PALM,
            )]);
            let f = s.engine.features(hand).unwrap();
            if rc.enters(GestureKind::Pinch, f) {
                first_enter = Some(s.tick);
            }
        }
        let first_enter = first_enter.unwrap();
        let pinch = blend(PoseKind::Open, PoseKind::Pinch, 1.0, hand, RIGHT_PALM);
        // Observations with the condition: `held` in total.
        s.hold(&[pinch], (held - 1) as u32);
        // Back to neutral, gradually.
        for k in 1..=5 {
            s.step(vec![blend(
                PoseKind::Open,
                PoseKind::Pinch,
                1.0 - 0.1 * k as f32,
                hand,
                RIGHT_PALM,
            )]);
        }
        let events = s.events();
        let start = events
            .iter()
            .find(|e| e.phase == GesturePhase::Start && e.gesture() == GestureKind::Pinch);
        let dwell = u64::from(rc.dwell.pinch.enter);
        if held <= dwell {
            assert!(start.is_none(), "held {held} observations: {start:?}");
        } else {
            assert_eq!(start.unwrap().tick, first_enter + dwell, "held {held}");
        }
    }
}

#[test]
fn release_dwell_is_respected_exactly() {
    let config = raw_config();
    let rc = config.recognizers;
    let hand = Handedness::Right;
    let mut s = Session::new(config);
    s.hold(
        &[blend(
            PoseKind::Open,
            PoseKind::Pinch,
            0.5,
            hand,
            RIGHT_PALM,
        )],
        60,
    );
    for k in 6..=10 {
        s.step(vec![blend(
            PoseKind::Open,
            PoseKind::Pinch,
            k as f32 / 10.0,
            hand,
            RIGHT_PALM,
        )]);
    }
    s.hold(
        &[blend(
            PoseKind::Open,
            PoseKind::Pinch,
            1.0,
            hand,
            RIGHT_PALM,
        )],
        20,
    );
    assert_eq!(starts(&s.events(), GestureKind::Pinch), 1);
    // Open until the hold condition fails, then keep that pose.
    let mut w = 1.0f32;
    let mut first_fail = None;
    while first_fail.is_none() {
        w -= 0.1;
        s.step(vec![blend(
            PoseKind::Open,
            PoseKind::Pinch,
            w,
            hand,
            RIGHT_PALM,
        )]);
        if !rc.holds(GestureKind::Pinch, s.engine.features(hand).unwrap()) {
            first_fail = Some(s.tick);
        }
    }
    s.hold(
        &[blend(PoseKind::Open, PoseKind::Pinch, w, hand, RIGHT_PALM)],
        10,
    );
    let end = s
        .events()
        .into_iter()
        .find(|e| e.phase == GesturePhase::End)
        .unwrap();
    assert_eq!(end.end_reason, Some(GestureEndReason::Released));
    assert_eq!(
        end.tick,
        first_fail.unwrap() + u64::from(rc.dwell.pinch.exit)
    );
}

#[test]
fn random_sequences_with_tracking_losses_pair_every_start() {
    let validator = gesture_event_validator();
    let kinds = PoseKind::ALL;
    for seed in 0..6u64 {
        let mut rng = ChaCha8Rng::seed_from_u64(100 + seed);
        let mut s = Session::with_defaults();
        let mut current = [PoseKind::Open, PoseKind::Open];
        for _segment in 0..60 {
            let duration = rng.gen_range(1..80);
            let next = [
                kinds[rng.gen_range(0..kinds.len())],
                kinds[rng.gen_range(0..kinds.len())],
            ];
            let present = [rng.gen_bool(0.85), rng.gen_bool(0.85)];
            let confidence = if rng.gen_bool(0.1) { 0.3 } else { 1.0 };
            s.peripheral.clutch_pressed = rng.gen_bool(0.6);
            if rng.gen_bool(0.1) {
                let tool = Tool::ALL[rng.gen_range(0..Tool::ALL.len())];
                s.set_tool(tool);
            }
            if rng.gen_bool(0.03) {
                let out = s.engine.cancel_all();
                s.command(out);
            }
            for k in 0..duration {
                let w = ((k + 1) as f32 / 10.0).min(1.0);
                let mut hands = Vec::new();
                for (i, hand) in [Handedness::Left, Handedness::Right]
                    .into_iter()
                    .enumerate()
                {
                    if present[i] {
                        let mut h = blend(current[i], next[i], w, hand, palm_of(hand));
                        h = noisy(&h, &mut rng, 0.001);
                        h.confidence = confidence;
                        hands.push(h);
                    }
                }
                s.step(hands);
            }
            current = next;
        }
        // Everything ends once both hands are gone for longer than the loss time.
        s.absent(20);
        let events = s.events();
        assert_eq!(assert_paired(&events), 0, "seed {seed}");
        assert_eq!(assert_actions_paired(&s.actions()), 0, "seed {seed}");
        assert!(
            events
                .iter()
                .any(|e| e.end_reason == Some(GestureEndReason::TrackingLost)),
            "seed {seed}: the sequence exercises tracking losses"
        );
        assert_events_valid(&validator, &events);
        // Gesture ids are consecutive from 1.
        let mut ids: Vec<u64> = events
            .iter()
            .filter(|e| e.phase == GesturePhase::Start)
            .map(|e| e.gesture_id)
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, (1..=ids.len() as u64).collect::<Vec<_>>());
    }
}

#[test]
fn two_hand_pinch_supersedes_and_ends_on_tool_change() {
    let validator = gesture_event_validator();
    let mut s = Session::with_defaults();
    let left = blend(
        PoseKind::Open,
        PoseKind::Pinch,
        1.0,
        Handedness::Left,
        LEFT_PALM,
    );
    let right = blend(
        PoseKind::Open,
        PoseKind::Pinch,
        1.0,
        Handedness::Right,
        RIGHT_PALM,
    );
    s.hold(&[left, right], 80);
    let events = s.events();
    let superseded = events
        .iter()
        .filter(|e| e.end_reason == Some(GestureEndReason::Superseded))
        .count();
    assert_eq!(superseded, 2);
    assert_eq!(starts(&events, GestureKind::TwoHandPinch), 1);
    s.peripheral = CLUTCH;
    s.set_tool(Tool::Measure);
    s.hold(&[left, right], 10);
    let events = s.events();
    let end = events
        .iter()
        .find(|e| e.gesture() == GestureKind::TwoHandPinch && e.phase == GesturePhase::End)
        .unwrap();
    assert_eq!(end.end_reason, Some(GestureEndReason::Cancelled));
    // The held pinches start again as one-hand pinches, but they were not formed by an
    // observed movement: with the clutch pressed they still place nothing.
    assert_eq!(starts(&events, GestureKind::Pinch), 4);
    assert!(!s
        .actions()
        .iter()
        .any(|a| matches!(a, starkpel_gesture::Action::PlaceMeasurePoint { .. })));
    assert_events_valid(&validator, &events);
}
