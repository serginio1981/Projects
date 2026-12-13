//! Safety of the interaction: deliberate start through the hysteresis band, same-tool
//! `set_tool`, fail-safe initial peripheral state, and invariants over random sequences (no
//! scene change without interaction enabled, nothing destructive without arming).

mod common;

use common::*;
use glam::{Quat, Vec3};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use starkpel_core::common::{ArmingCause, DestructiveTool, Tool};
use starkpel_core::gesture_event::{GestureKind, GesturePhase};
use starkpel_core::hand::{Hand, HandFrame, Handedness};
use starkpel_core::ids::Slug;
use starkpel_core::peripheral::PeripheralInputs;
use starkpel_core::synth_hand::{PoseKind, SynthHand};
use starkpel_gesture::{
    Action, ActionEndReason, ActionPhase, ArmError, FeatureParams, GestureConfig, HandFeatures,
    InteractionEngine, RecognizerConfig, RuntimeGate, StepInput, StepOutput, TimedFrame,
};

const R: Handedness = Handedness::Right;

fn pinch_w_in_hysteresis_band() -> f32 {
    // Largest blend weight from open to pinch whose aperture is inside the band where the pinch
    // holds but does not enter (looser than the entry threshold, tighter than the exit one).
    let c = RecognizerConfig::DEFAULT;
    let mut w = 1.0f32;
    loop {
        let joints = SynthHand::embedded().interpolate(
            R,
            &starkpel_core::synth_hand::PosePlacement {
                kind: PoseKind::Open,
                position: RIGHT_PALM,
                orientation: Quat::IDENTITY,
            },
            &starkpel_core::synth_hand::PosePlacement {
                kind: PoseKind::Pinch,
                position: RIGHT_PALM,
                orientation: Quat::IDENTITY,
            },
            w,
        );
        let f = HandFeatures::compute(&joints, R, Vec3::ZERO, &FeatureParams::DEFAULT).unwrap();
        let mid = 0.5 * (c.pinch_enter_rel + c.pinch_exit_rel);
        if f.pinch_aperture_rel >= mid {
            assert!(f.pinch_aperture_rel < c.pinch_exit_rel);
            return w;
        }
        w -= 0.005;
        assert!(w > 0.0);
    }
}

fn destructive_begins(actions: &[Action]) -> usize {
    actions
        .iter()
        .filter(|a| a.is_destructive() && a.phase() == Some(ActionPhase::Begin))
        .count()
}

fn armed_resect_with_clutch() -> Session {
    let mut s = Session::with_defaults();
    s.set_tool(Tool::Resect);
    s.peripheral = CLUTCH;
    s.absent(1);
    let out = s
        .engine
        .arm(DestructiveTool::Resect, ArmingCause::Command)
        .unwrap();
    s.command(out);
    s
}

/// A held pinch that loosens inside the hysteresis band and tightens again was never released:
/// after `cancel_all` it must not start a resection.
#[test]
fn pinch_held_in_the_hysteresis_band_is_not_a_new_start_after_cancel() {
    let band = pinch_w_in_hysteresis_band();
    let mut s = armed_resect_with_clutch();
    let out = s.form(PoseKind::Pinch, R, RIGHT_PALM, 20);
    assert_eq!(destructive_begins(&out.actions), 1, "first stroke");
    // The pinch loosens (never beyond the exit threshold): the stroke goes on.
    s.morph(PoseKind::Pinch, R, RIGHT_PALM, 1.0, band, 15);
    s.hold(&[toward(PoseKind::Pinch, band, R, RIGHT_PALM)], 15);
    assert_eq!(s.engine.active_action_count(), 1);
    let cancelled = s.engine.cancel_all();
    let out = s.command(cancelled);
    assert!(out.actions.iter().any(|a| matches!(
        a.phase(),
        Some(ActionPhase::End {
            reason: ActionEndReason::Cancelled,
            ..
        })
    )));
    // Still loose, then tightened: the same pinch, never released.
    let mut later = s.hold(&[toward(PoseKind::Pinch, band, R, RIGHT_PALM)], 15);
    merge(
        &mut later,
        s.morph(PoseKind::Pinch, R, RIGHT_PALM, band, 1.0, 15),
    );
    merge(
        &mut later,
        s.hold(&[toward(PoseKind::Pinch, 1.0, R, RIGHT_PALM)], 30),
    );
    assert!(later
        .gesture_events
        .iter()
        .any(|e| e.gesture() == GestureKind::Pinch && e.phase == GesturePhase::Start));
    assert_eq!(destructive_begins(&later.actions), 0, "{:?}", later.actions);
    // Releasing beyond the exit threshold and pinching again does act.
    s.morph(PoseKind::Pinch, R, RIGHT_PALM, 1.0, 0.5, 10);
    let mut again = s.morph(PoseKind::Pinch, R, RIGHT_PALM, 0.5, 1.0, 10);
    merge(
        &mut again,
        s.hold(&[toward(PoseKind::Pinch, 1.0, R, RIGHT_PALM)], 10),
    );
    assert_eq!(destructive_begins(&again.actions), 1);
}

/// Same rule after a tracking loss: the hand comes back with a loose pinch and tightens it.
#[test]
fn pinch_held_in_the_hysteresis_band_is_not_a_new_start_after_reacquisition() {
    let band = pinch_w_in_hysteresis_band();
    let mut s = Session::with_defaults();
    s.set_tool(Tool::Resect);
    s.absent(1);
    let out = s
        .engine
        .arm(DestructiveTool::Resect, ArmingCause::Command)
        .unwrap();
    s.command(out);
    // Pinch formed with the clutch released (no action, no disarm on loss).
    s.form(PoseKind::Pinch, R, RIGHT_PALM, 10);
    s.absent(15);
    assert_eq!(s.engine.armed(), Some(DestructiveTool::Resect));
    // Back with a loose pinch, then tightened, then the clutch.
    s.hold(&[toward(PoseKind::Pinch, band, R, RIGHT_PALM)], 20);
    s.morph(PoseKind::Pinch, R, RIGHT_PALM, band, 1.0, 10);
    s.peripheral = CLUTCH;
    let out = s.hold(&[toward(PoseKind::Pinch, 1.0, R, RIGHT_PALM)], 60);
    assert!(out
        .gesture_events
        .iter()
        .any(|e| e.gesture() == GestureKind::Pinch && e.phase == GesturePhase::Start));
    assert_eq!(destructive_begins(&out.actions), 0, "{:?}", out.actions);
}

/// The right hand is lost while open and comes back already pinching (the left hand stays in
/// view, so nothing disarms): the pinch was not formed by an observed movement and must not act.
#[test]
fn neutral_seen_before_a_loss_does_not_count_after_it() {
    let mut s = armed_resect_with_clutch();
    let left = approach(PoseKind::Fist, 0.5, Handedness::Left, LEFT_PALM);
    s.hold(&[left, toward(PoseKind::Pinch, 0.5, R, RIGHT_PALM)], 60);
    s.hold(&[left], 15);
    assert_eq!(
        s.engine.tracking_state(R),
        starkpel_gesture::TrackState::Lost
    );
    assert_eq!(s.engine.armed(), Some(DestructiveTool::Resect));
    let out = s.hold(&[left, toward(PoseKind::Pinch, 1.0, R, RIGHT_PALM)], 80);
    assert!(out
        .gesture_events
        .iter()
        .any(|e| e.gesture() == GestureKind::Pinch && e.phase == GesturePhase::Start));
    assert_eq!(destructive_begins(&out.actions), 0, "{:?}", out.actions);
}

fn disarms(out: &StepOutput) -> Vec<ArmingCause> {
    out.actions
        .iter()
        .filter_map(|a| match a {
            Action::Arming(t) if !t.armed => Some(t.cause),
            _ => None,
        })
        .collect()
}

/// Tracking loss disarms when the lost hand was acting (a gesture while interaction was
/// enabled, even without an action of the tool) or when no hand is left with the clutch pressed;
/// the loss of an idle hand while the other one stays does not.
#[test]
fn tracking_loss_disarms_only_for_an_acting_hand_or_when_no_hand_is_left() {
    let left = approach(PoseKind::Fist, 0.5, Handedness::Left, LEFT_PALM);
    // An idle right hand lost, the left one still in view: no notice, still armed.
    let mut s = armed_resect_with_clutch();
    s.hold(&[left, toward(PoseKind::Pinch, 0.5, R, RIGHT_PALM)], 60);
    let out = s.hold(&[left], 15);
    assert!(disarms(&out).is_empty(), "{:?}", out.actions);
    assert!(!out
        .actions
        .iter()
        .any(|a| matches!(a, Action::TrackingLost { .. })));
    assert_eq!(s.engine.armed(), Some(DestructiveTool::Resect));
    // A right hand holding a grab (no action with `resect`) while acting: notice and disarm.
    let mut s = armed_resect_with_clutch();
    s.hold(&[left, approach(PoseKind::Fist, 0.5, R, RIGHT_PALM)], 60);
    s.hold(&[left, toward(PoseKind::Fist, 1.0, R, RIGHT_PALM)], 20);
    assert_eq!(s.engine.active_action_count(), 0);
    let out = s.hold(&[left], 15);
    assert!(out
        .actions
        .contains(&Action::TrackingLost { hand: Some(R) }));
    assert_eq!(disarms(&out), vec![ArmingCause::TrackingLost]);
    // No hand left with the clutch pressed: notice once and disarm.
    let mut s = armed_resect_with_clutch();
    s.hold(&[left], 60);
    let out = s.absent(30);
    let notices = out
        .actions
        .iter()
        .filter(|a| **a == Action::TrackingLost { hand: None })
        .count();
    assert_eq!(notices, 1);
    assert_eq!(disarms(&out), vec![ArmingCause::TrackingLost]);
}

/// The runtime gate is part of `acting`: with the supervisor not allowing, nothing acts, and
/// closing it ends an action in progress with `gate_closed`.
#[test]
fn closed_supervisor_gate_blocks_and_ends_actions() {
    let mut s = Session::with_defaults();
    s.peripheral = CLUTCH;
    s.gate = RuntimeGate {
        supervisor_allows: false,
        ..RuntimeGate::OPEN
    };
    let out = s.form(PoseKind::Fist, R, RIGHT_PALM, 20);
    assert!(out.gesture_events.iter().all(|e| !e.acting));
    assert!(!out.actions.iter().any(Action::modifies_scene));
    let mut s = Session::with_defaults();
    s.peripheral = CLUTCH;
    s.form(PoseKind::Fist, R, RIGHT_PALM, 20);
    assert_eq!(s.engine.active_action_count(), 1);
    s.gate.supervisor_allows = false;
    let out = s.hold(&[toward(PoseKind::Fist, 1.0, R, RIGHT_PALM)], 2);
    assert!(out.actions.iter().any(|a| matches!(
        a.phase(),
        Some(ActionPhase::End {
            reason: ActionEndReason::GateClosed,
            ..
        })
    )));
    assert_eq!(s.engine.active_action_count(), 0);
}

/// A risk alert raised during a resection stroke ends it, discarded.
#[test]
fn risk_pending_ends_the_destructive_action_in_progress() {
    let mut s = armed_resect_with_clutch();
    s.form(PoseKind::Pinch, R, RIGHT_PALM, 10);
    assert_eq!(s.engine.active_action_count(), 1);
    s.gate.risk_pending = true;
    let out = s.hold(&[toward(PoseKind::Pinch, 1.0, R, RIGHT_PALM)], 2);
    assert_eq!(
        phases(&out, Action::is_destructive),
        vec![ActionPhase::End {
            reason: ActionEndReason::RiskPending,
            outcome: starkpel_gesture::ActionOutcome::Discarded
        }]
    );
    // Still armed: the runtime blocks removal until the risk is acknowledged.
    assert_eq!(s.engine.armed(), Some(DestructiveTool::Resect));
}

/// `set_tool` with the active tool still cancels the action in progress and disarms
/// (ws-protocol, command table: "also if it is the same one").
#[test]
fn set_tool_with_the_same_tool_disarms_and_cancels() {
    let mut s = armed_resect_with_clutch();
    s.form(PoseKind::Pinch, R, RIGHT_PALM, 10);
    assert_eq!(s.engine.active_action_count(), 1);
    let out = s.set_tool(Tool::Resect);
    assert!(out.actions.iter().any(|a| matches!(
        a.phase(),
        Some(ActionPhase::End {
            reason: ActionEndReason::ToolChanged,
            ..
        })
    )));
    assert!(out.actions.iter().any(|a| matches!(
        a,
        Action::Arming(t) if !t.armed && t.cause == ArmingCause::ToolChanged
    )));
    assert_eq!(s.engine.armed(), None);
    assert_eq!(s.engine.tool(), Tool::Resect);
    assert_eq!(s.engine.active_action_count(), 0);
}

/// Before the first step the peripheral state is unknown: the engine assumes the fail-safe
/// state (pedal protocol, section 9.2), so arming is refused and a first disconnected step is
/// not an edge.
#[test]
fn initial_peripheral_state_is_fail_safe() {
    let mut engine = InteractionEngine::new(GestureConfig::default()).unwrap();
    engine.set_tool(Tool::Incise);
    assert_eq!(
        engine.arm(DestructiveTool::Incise, ArmingCause::Command),
        Err(ArmError::PeripheralNotReady)
    );
    let out = engine.step(&StepInput::new(1, &[], PeripheralInputs::DISCONNECTED));
    assert!(out.actions.is_empty(), "{:?}", out.actions);
}

// ---------------------------------------------------------------------------------------------
// Random sequences: safety invariants checked independently of the engine internals.

#[derive(Clone)]
enum Cmd {
    SetTool(Tool),
    Arm,
    Disarm,
    CancelAll,
}

struct Step {
    tick: u64,
    hands: Vec<Hand>,
    peripheral: PeripheralInputs,
    gate: RuntimeGate,
    cmd: Option<Cmd>,
}

fn random_script(seed: u64) -> Vec<Step> {
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let mut steps = Vec::new();
    let mut tick = 0;
    let mut poses = [PoseKind::Open, PoseKind::Open];
    for _ in 0..80 {
        let next = [
            PoseKind::ALL[rng.gen_range(0..PoseKind::ALL.len())],
            PoseKind::ALL[rng.gen_range(0..PoseKind::ALL.len())],
        ];
        let duration = rng.gen_range(1..70);
        let peripheral = PeripheralInputs {
            connected: !rng.gen_bool(0.04),
            clutch_pressed: rng.gen_bool(0.7),
            stop_asserted: rng.gen_bool(0.05),
            aux_pressed: rng.gen_bool(0.15),
        };
        let gate = RuntimeGate {
            session_active: !rng.gen_bool(0.05),
            supervisor_allows: !rng.gen_bool(0.08),
            risk_pending: rng.gen_bool(0.08),
        };
        let present = [rng.gen_bool(0.85), rng.gen_bool(0.9)];
        let cmd = match rng.gen_range(0..10) {
            0 => Some(Cmd::SetTool(Tool::ALL[rng.gen_range(0..Tool::ALL.len())])),
            1 | 2 => Some(Cmd::Arm),
            3 => Some(Cmd::Disarm),
            4 => Some(Cmd::CancelAll),
            5 | 6 => Some(Cmd::SetTool(if rng.gen_bool(0.5) {
                Tool::Resect
            } else {
                Tool::Incise
            })),
            _ => None,
        };
        for k in 0..duration {
            tick += 1;
            let w = ((k + 1) as f32 / 8.0).min(1.0);
            let mut hands = Vec::new();
            for (i, hand) in Handedness::ALL.iter().copied().enumerate() {
                if present[i] {
                    let h = blend(poses[i], next[i], w, hand, palm_of(hand));
                    hands.push(noisy(&h, &mut rng, 0.001));
                }
            }
            steps.push(Step {
                tick,
                hands,
                peripheral,
                gate,
                cmd: if k == 0 { cmd.clone() } else { None },
            });
        }
        poses = next;
    }
    steps
}

/// Mirror of the arming state kept from the `Arming` actions only.
#[derive(Default)]
struct Mirror {
    armed: Option<DestructiveTool>,
    open_destructive: Vec<u64>,
}

impl Mirror {
    fn apply_arming(&mut self, out: &StepOutput) {
        for a in &out.actions {
            if let Action::Arming(t) = a {
                self.armed = t.armed.then_some(t.tool);
            }
            if let (true, Some(id), Some(true)) =
                (a.is_destructive(), a.id(), a.phase().map(|p| p.is_end()))
            {
                self.open_destructive.retain(|x| *x != id);
            }
        }
    }
}

fn run_checked(steps: &[Step]) -> Vec<StepOutput> {
    let mut engine = InteractionEngine::new(GestureConfig::default()).unwrap();
    let mut mirror = Mirror::default();
    let mut log = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        if let Some(cmd) = &step.cmd {
            let out = match cmd {
                Cmd::SetTool(t) => engine.set_tool(*t),
                Cmd::Arm => engine
                    .tool()
                    .as_destructive()
                    .and_then(|d| engine.arm(d, ArmingCause::Command).ok())
                    .unwrap_or_default(),
                Cmd::Disarm => engine.disarm(ArmingCause::Command),
                Cmd::CancelAll => engine.cancel_all(),
            };
            // A command never begins or updates anything that changes the scene.
            for a in &out.actions {
                assert!(
                    !a.modifies_scene() || a.phase().is_some_and(|p| p.is_end()),
                    "command produced {a:?}"
                );
            }
            mirror.apply_arming(&out);
            log.push(out);
        }
        let frame = HandFrame {
            frame_id: index as u64 + 1,
            t_capture_ns: step.tick * TICK_NS,
            source: Slug::new("synthetic").unwrap(),
            hands: step.hands.clone(),
        };
        let timed = [TimedFrame {
            frame: &frame,
            t_ingress_ns: frame.t_capture_ns + 2_000_000,
        }];
        let p = step.peripheral.fail_safe();
        let acting = step.gate.session_active
            && step.gate.supervisor_allows
            && p.connected
            && p.clutch_pressed
            && !p.stop_asserted;
        let armed_before = mirror.armed;
        let out = engine.step(&StepInput {
            tick: step.tick,
            frames: &timed,
            peripheral: step.peripheral,
            gate: step.gate,
            proximity: None,
        });
        mirror.apply_arming(&out);
        // The arming state can only drop during a step (arming is a runtime command).
        assert!(
            mirror.armed.is_none() || mirror.armed == armed_before,
            "armed inside a step"
        );
        assert_eq!(engine.armed(), mirror.armed);
        for e in &out.gesture_events {
            assert_eq!(e.acting, acting, "acting flag {e:?}");
        }
        for a in &out.actions {
            let continuing = matches!(
                a.phase(),
                Some(ActionPhase::Begin) | Some(ActionPhase::Update)
            );
            let placing = matches!(
                a,
                Action::PlaceMeasurePoint { .. } | Action::PlaceAnnotation { .. }
            );
            if continuing || placing {
                assert!(acting, "scene change without interaction enabled: {a:?}");
            }
            if a.is_destructive() {
                let id = a.id().unwrap();
                if continuing {
                    let tool = match a {
                        Action::ResectStroke { .. } => DestructiveTool::Resect,
                        _ => DestructiveTool::Incise,
                    };
                    assert_eq!(mirror.armed, Some(tool), "destructive without arming {a:?}");
                    assert!(!step.gate.risk_pending, "destructive with a risk pending");
                    if a.phase() == Some(ActionPhase::Begin) {
                        mirror.open_destructive.push(id);
                    } else {
                        assert!(mirror.open_destructive.contains(&id));
                    }
                } else {
                    mirror.open_destructive.retain(|x| *x != id);
                }
            }
        }
        // Nothing destructive stays open once disarmed.
        if mirror.armed.is_none() {
            assert!(
                mirror.open_destructive.is_empty(),
                "destructive action survives disarm"
            );
        }
        log.push(out);
    }
    log
}

#[test]
fn random_sequences_keep_the_safety_invariants() {
    let mut destructive_seen = 0;
    for seed in 0..12u64 {
        let script = random_script(1000 + seed);
        let a = run_checked(&script);
        // Determinism of the whole output, commands included.
        let b = run_checked(&script);
        assert_eq!(a, b, "seed {seed}");
        let actions: Vec<Action> = a.iter().flat_map(|o| o.actions.clone()).collect();
        assert_actions_paired(&actions);
        let _ = actions_open(&actions);
        destructive_seen += destructive_begins(&actions);
    }
    // The sequences do reach the destructive tools armed (otherwise the test proves nothing).
    assert!(destructive_seen > 0);
}

fn actions_open(actions: &[Action]) -> usize {
    let mut open = std::collections::BTreeSet::new();
    for a in actions {
        if let (Some(id), Some(p)) = (a.id(), a.phase()) {
            match p {
                ActionPhase::Begin => {
                    open.insert(id);
                }
                ActionPhase::End { .. } => {
                    open.remove(&id);
                }
                ActionPhase::Update => {}
            }
        }
    }
    open.len()
}
