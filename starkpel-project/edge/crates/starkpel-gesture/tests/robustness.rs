//! Determinism and hostile inputs: the same frames give the same outputs, and malformed or
//! out-of-order frames never panic nor break the contract.

mod common;

use common::*;
use glam::Vec3;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use starkpel_core::common::{ArmingCause, Tool};
use starkpel_core::hand::{Hand, HandFrame, Handedness};
use starkpel_core::ids::Slug;
use starkpel_core::peripheral::PeripheralInputs;
use starkpel_core::synth_hand::PoseKind;
use starkpel_gesture::{
    GestureConfig, InteractionEngine, RuntimeGate, SphereSurface, StepInput, StepOutput, TimedFrame,
};

/// A random session (poses, hands, clutch, stop, aux, tools, gate), as a list of steps.
type ScriptStep = (
    u64,
    Vec<(HandFrame, u64)>,
    PeripheralInputs,
    RuntimeGate,
    Option<Tool>,
);

struct Script {
    steps: Vec<ScriptStep>,
}

fn script(seed: u64, hostile: bool) -> Script {
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let mut steps = Vec::new();
    let mut tick = 0u64;
    let mut frame_id = 0u64;
    let mut poses = [PoseKind::Open, PoseKind::Open];
    let mut peripheral = PeripheralInputs::INITIAL;
    for _segment in 0..50 {
        let next = [
            PoseKind::ALL[rng.gen_range(0..PoseKind::ALL.len())],
            PoseKind::ALL[rng.gen_range(0..PoseKind::ALL.len())],
        ];
        let duration = rng.gen_range(1..60);
        peripheral.clutch_pressed = rng.gen_bool(0.6);
        peripheral.stop_asserted = rng.gen_bool(0.05);
        peripheral.connected = !rng.gen_bool(0.03);
        peripheral.aux_pressed = rng.gen_bool(0.2);
        let gate = RuntimeGate {
            session_active: !rng.gen_bool(0.05),
            supervisor_allows: !rng.gen_bool(0.05),
            risk_pending: rng.gen_bool(0.05),
        };
        let tool = rng
            .gen_bool(0.15)
            .then(|| Tool::ALL[rng.gen_range(0..Tool::ALL.len())]);
        let present = [rng.gen_bool(0.85), rng.gen_bool(0.85)];
        for k in 0..duration {
            tick += 1;
            let w = ((k + 1) as f32 / 8.0).min(1.0);
            let mut frames = Vec::new();
            let per_tick = if hostile { rng.gen_range(0..3) } else { 1 };
            for _ in 0..per_tick {
                frame_id += 1;
                let mut hands: Vec<Hand> = Vec::new();
                for (i, hand) in Handedness::ALL.iter().copied().enumerate() {
                    if present[i] {
                        let h = blend(poses[i], next[i], w, hand, palm_of(hand));
                        hands.push(noisy(&h, &mut rng, 0.001));
                    }
                }
                let mut t_capture = tick * TICK_NS;
                if hostile {
                    match rng.gen_range(0..14) {
                        0 => {
                            if let Some(h) = hands.first_mut() {
                                h.joints[rng.gen_range(0..26)][1] = f32::NAN;
                            }
                        }
                        1 => hands.clear(),
                        2 => {
                            let extra = hands.first().copied();
                            hands.extend(extra);
                        }
                        3 => {
                            let extra = hands.first().copied();
                            hands.extend(extra);
                            hands.extend(extra);
                        }
                        4 => t_capture = t_capture.saturating_sub(rng.gen_range(0..200) * TICK_NS),
                        5 => t_capture += rng.gen_range(1..100) * 1_000_000_000,
                        6 => {
                            if let Some(h) = hands.first_mut() {
                                h.confidence = [f32::NAN, -1.0, 2.0, 0.0][rng.gen_range(0..4)];
                            }
                        }
                        7 => {
                            if let Some(h) = hands.first_mut() {
                                h.joints[3] = [1e30, -1e30, 1e30];
                            }
                        }
                        8 => {
                            if let Some(h) = hands.first_mut() {
                                h.joints = [[0.1, 0.2, 0.3]; 26];
                            }
                        }
                        9 => {
                            if let Some(h) = hands.first_mut() {
                                for j in &mut h.joints {
                                    j[0] += 0.5;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                let ingress = if hostile && rng.gen_bool(0.05) {
                    t_capture + 500_000_000
                } else {
                    t_capture + 2_000_000
                };
                frames.push((
                    HandFrame {
                        frame_id,
                        t_capture_ns: t_capture,
                        source: Slug::new("synthetic").unwrap(),
                        hands,
                    },
                    ingress,
                ));
            }
            let step_tick = if hostile && rng.gen_bool(0.03) {
                tick.saturating_sub(rng.gen_range(0..50))
            } else {
                tick
            };
            steps.push((
                step_tick,
                frames,
                peripheral,
                gate,
                if k == 0 { tool } else { None },
            ));
        }
        poses = next;
    }
    Script { steps }
}

fn run(script: &Script) -> Vec<StepOutput> {
    let mut engine = InteractionEngine::new(GestureConfig::default()).unwrap();
    let surface = SphereSurface {
        center: Vec3::new(0.0, 0.1, -0.3),
        radius_m: 0.12,
    };
    let mut log = Vec::new();
    for (tick, frames, peripheral, gate, tool) in &script.steps {
        if let Some(tool) = tool {
            log.push(engine.set_tool(*tool));
            if let Some(d) = tool.as_destructive() {
                if let Ok(out) = engine.arm(d, ArmingCause::Command) {
                    log.push(out);
                }
            }
        }
        let timed: Vec<TimedFrame<'_>> = frames
            .iter()
            .map(|(frame, ingress)| TimedFrame {
                frame,
                t_ingress_ns: *ingress,
            })
            .collect();
        let input = StepInput {
            tick: *tick,
            frames: &timed,
            peripheral: *peripheral,
            gate: *gate,
            proximity: Some(&surface),
        };
        log.push(engine.step(&input));
    }
    // Drain: no hands for a while, clutch released.
    let last = engine.last_tick().unwrap_or(0);
    for k in 1..=20 {
        let input = StepInput::new(last + k, &[], PeripheralInputs::INITIAL);
        log.push(engine.step(&input));
    }
    log
}

fn flatten(log: &[StepOutput]) -> StepOutput {
    let mut all = StepOutput::default();
    for out in log {
        merge(&mut all, out.clone());
    }
    all
}

#[test]
fn same_inputs_give_the_same_outputs() {
    for seed in [5u64, 6] {
        let s = script(seed, false);
        let a = run(&s);
        let b = run(&s);
        assert_eq!(a, b, "seed {seed}");
        let all = flatten(&a);
        assert!(!all.gesture_events.is_empty());
        assert!(!all.actions.is_empty());
    }
    let s = script(9, true);
    assert_eq!(run(&s), run(&s));
}

#[test]
fn hostile_frames_do_not_panic_or_break_the_contract() {
    let validator = gesture_event_validator();
    for seed in 20..26u64 {
        let all = flatten(&run(&script(seed, true)));
        assert_events_valid(&validator, &all.gesture_events);
        assert_eq!(assert_paired(&all.gesture_events), 0, "seed {seed}");
        assert_eq!(assert_actions_paired(&all.actions), 0, "seed {seed}");
        for record in &all.targeting {
            for sample in record.to_metric_samples() {
                starkpel_core::Validate::validate(&sample).unwrap();
            }
        }
        // Ticks in the outputs never go backwards.
        let ticks: Vec<u64> = all.gesture_events.iter().map(|e| e.tick).collect();
        assert!(ticks.windows(2).all(|w| w[0] <= w[1]), "seed {seed}");
    }
}

#[test]
fn each_hostile_case_is_refused_and_counted() {
    let mut s = Session::with_defaults();
    let good = toward(PoseKind::Pinch, 0.5, Handedness::Right, RIGHT_PALM);
    s.hold(&[good], 50);
    let before = s.engine.tracker(Handedness::Right).counters();
    // NaN joint.
    let mut nan = good;
    nan.joints[5][0] = f32::NAN;
    s.step(vec![nan]);
    // Two right hands: both ignored.
    s.step(vec![good, good]);
    // Three hands (two left).
    let left = toward(PoseKind::Pinch, 0.5, Handedness::Left, LEFT_PALM);
    s.step(vec![left, left, good]);
    // Zero hands.
    s.step(vec![]);
    let after = s.engine.tracker(Handedness::Right).counters();
    assert_eq!(after.non_finite, before.non_finite + 1);
    assert_eq!(after.duplicate, before.duplicate + 1);
    assert_eq!(s.engine.tracker(Handedness::Left).counters().duplicate, 1);
    // A frame older than the previous one, then the tick going backwards.
    let frame = HandFrame {
        frame_id: 999,
        t_capture_ns: TICK_NS,
        source: Slug::new("synthetic").unwrap(),
        hands: vec![good],
    };
    let timed = [TimedFrame {
        frame: &frame,
        t_ingress_ns: TICK_NS + 1_000_000,
    }];
    let out = s.engine.step(&StepInput::new(3, &timed, IDLE));
    assert!(out.gesture_events.iter().all(|e| e.tick >= 50));
    let counters = s.engine.tracker(Handedness::Right).counters();
    assert_eq!(counters.not_later, after.not_later + 1);
    assert_eq!(s.engine.last_tick(), Some(s.tick));
    // Identifiers beyond the 53-bit range of the contracts are refused.
    let huge = HandFrame {
        frame_id: u64::MAX,
        t_capture_ns: (s.tick + 1) * TICK_NS,
        source: Slug::new("synthetic").unwrap(),
        hands: vec![good],
    };
    let timed = [TimedFrame {
        frame: &huge,
        t_ingress_ns: huge.t_capture_ns,
    }];
    s.engine.step(&StepInput::new(s.tick + 1, &timed, IDLE));
    s.tick += 1;
    assert_eq!(
        s.engine.tracker(Handedness::Right).counters().out_of_range,
        counters.out_of_range + 1
    );
    // A huge tick while a gesture is active: the end events stay valid.
    s.form(PoseKind::Pinch, Handedness::Right, RIGHT_PALM, 10);
    assert!(!s.engine.active_gestures().is_empty());
    let out = s.engine.step(&StepInput::new(
        u64::MAX,
        &[],
        PeripheralInputs::DISCONNECTED,
    ));
    assert!(!out.gesture_events.is_empty());
    assert!(out.gesture_events.iter().all(|e| e.validate_ok()));
    assert!(s.engine.active_gestures().is_empty());
}

trait ValidateOk {
    fn validate_ok(&self) -> bool;
}

impl ValidateOk for starkpel_core::gesture_event::GestureEvent {
    fn validate_ok(&self) -> bool {
        starkpel_core::Validate::validate(self).is_ok()
    }
}
