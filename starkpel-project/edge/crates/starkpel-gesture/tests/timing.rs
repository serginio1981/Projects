//! Cost of one engine step with two hands (run on demand, in release mode):
//! `cargo test -p starkpel-gesture --release --test timing -- --ignored --nocapture`.

mod common;

use common::*;
use starkpel_core::hand::Handedness;
use starkpel_core::synth_hand::PoseKind;
use std::time::Instant;

#[test]
#[ignore = "measurement, run on demand in release mode"]
fn step_cost_with_two_hands() {
    let mut s = Session::with_defaults();
    s.peripheral = CLUTCH;
    let steps = 20_000u32;
    let mut frames = Vec::with_capacity(steps as usize);
    for k in 0..steps {
        let w = 0.5 + 0.5 * ((k as f32) * 0.01).sin().abs();
        frames.push(vec![
            toward(PoseKind::Pinch, w, Handedness::Left, LEFT_PALM),
            toward(PoseKind::Fist, w, Handedness::Right, RIGHT_PALM),
        ]);
    }
    let start = Instant::now();
    for hands in frames {
        s.step(hands);
    }
    let elapsed = start.elapsed();
    eprintln!(
        "{steps} steps, two hands: {:.2} us per step (including the test harness log)",
        elapsed.as_secs_f64() * 1e6 / f64::from(steps)
    );
}
