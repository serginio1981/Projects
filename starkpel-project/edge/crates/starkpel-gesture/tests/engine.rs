//! Interaction engine: Midas touch, clutch, stop, halt, two-hand manipulation, resection and
//! incision geometry, motion scaling, snapping and targeting metrics.

mod common;

use common::*;
use glam::{Quat, Vec3};
use starkpel_core::common::{ArmingCause, Tool};
use starkpel_core::gesture_event::{GestureKind, GesturePhase};
use starkpel_core::hand::Handedness;
use starkpel_core::math::Plane3;
use starkpel_core::synth_hand::{PoseKind, SynthHand};
use starkpel_gesture::{
    Action, ActionEndReason, ActionOutcome, ActionPhase, FeatureParams, GestureConfig,
    HandFeatures, ManipulationSource, TargetingKind,
};

const R: Handedness = Handedness::Right;

fn is_manipulation(a: &Action) -> bool {
    matches!(a, Action::ModelManipulation { .. })
}

#[test]
fn without_clutch_gestures_are_recognized_but_nothing_acts() {
    for tool in Tool::ALL.iter().copied() {
        let mut s = Session::with_defaults();
        s.set_tool(tool);
        s.absent(1);
        if let Some(destructive) = tool.as_destructive() {
            let out = s.engine.arm(destructive, ArmingCause::Command).unwrap();
            s.command(out);
        }
        for target in [
            PoseKind::Fist,
            PoseKind::Pinch,
            PoseKind::Point,
            PoseKind::Flat,
        ] {
            s.form(target, R, RIGHT_PALM, 30);
            s.drag(target, R, RIGHT_PALM, RIGHT_PALM + Vec3::X * 0.03, 30, 5);
            s.morph(target, R, RIGHT_PALM + Vec3::X * 0.03, 1.0, 0.5, 10);
        }
        s.hold(&[toward(PoseKind::Flat, 0.0, R, RIGHT_PALM)], 60);
        let events = s.events();
        assert!(events.len() > 20, "{tool}: gestures recognized");
        assert!(events.iter().all(|e| !e.acting));
        assert!(
            !s.actions().iter().any(Action::modifies_scene),
            "{tool}: {:?}",
            s.actions()
        );
        assert!(!s.actions().iter().any(|a| matches!(a, Action::Halt { .. })));
    }
}

#[test]
fn releasing_the_clutch_ends_the_grab_and_a_held_grab_does_not_resume() {
    let mut s = Session::with_defaults();
    s.peripheral = CLUTCH;
    let out = s.form(PoseKind::Fist, R, RIGHT_PALM, 20);
    let p = phases(&out, is_manipulation);
    assert_eq!(p[0], ActionPhase::Begin);
    assert!(p[1..].iter().all(|p| *p == ActionPhase::Update));
    let out = s.drag(
        PoseKind::Fist,
        R,
        RIGHT_PALM,
        RIGHT_PALM + Vec3::Y * 0.02,
        20,
        0,
    );
    assert!(!out.actions.is_empty());
    assert!(phases(&out, is_manipulation)
        .iter()
        .all(|p| *p == ActionPhase::Update));
    s.peripheral = IDLE;
    let out = s.hold(
        &[toward(PoseKind::Fist, 1.0, R, RIGHT_PALM + Vec3::Y * 0.02)],
        5,
    );
    assert_eq!(
        phases(&out, is_manipulation),
        vec![ActionPhase::End {
            reason: ActionEndReason::ClutchReleased,
            outcome: ActionOutcome::Committed
        }]
    );
    // Clutch pressed again with the fist still held: no action until a new grab.
    s.peripheral = CLUTCH;
    let out = s.hold(
        &[toward(PoseKind::Fist, 1.0, R, RIGHT_PALM + Vec3::Y * 0.02)],
        40,
    );
    assert!(out.actions.is_empty(), "{:?}", out.actions);
    s.morph(PoseKind::Fist, R, RIGHT_PALM + Vec3::Y * 0.02, 1.0, 0.5, 10);
    s.hold(
        &[toward(PoseKind::Fist, 0.5, R, RIGHT_PALM + Vec3::Y * 0.02)],
        5,
    );
    let out = s.morph(PoseKind::Fist, R, RIGHT_PALM + Vec3::Y * 0.02, 0.5, 1.0, 10);
    let more = s.hold(
        &[toward(PoseKind::Fist, 1.0, R, RIGHT_PALM + Vec3::Y * 0.02)],
        10,
    );
    let mut begins = phases(&out, is_manipulation);
    begins.extend(phases(&more, is_manipulation));
    assert_eq!(begins.first(), Some(&ActionPhase::Begin));
    assert_eq!(assert_actions_paired(&s.actions()), 1);
}

#[test]
fn grab_manipulation_follows_the_palm() {
    let mut s = Session::with_defaults();
    s.peripheral = CLUTCH;
    s.form(PoseKind::Fist, R, RIGHT_PALM, 10);
    let pivot = match s.actions().iter().find(|a| is_manipulation(a)) {
        Some(Action::ModelManipulation { pivot, .. }) => *pivot,
        other => panic!("{other:?}"),
    };
    let d = Vec3::new(0.03, -0.02, 0.01);
    let out = s.drag(PoseKind::Fist, R, RIGHT_PALM, RIGHT_PALM + d, 40, 120);
    let Some(Action::ModelManipulation { transform, .. }) =
        out.actions.iter().rev().find(|a| is_manipulation(a))
    else {
        panic!("no update");
    };
    // The pivot moves with the palm and no rotation appears from a pure translation.
    assert!(transform.transform_point(pivot).distance(pivot + d) < 1e-3);
    assert!(transform.rotation.angle_between(Quat::IDENTITY) < 0.01);
    assert_eq!(transform.scale, 1.0);
}

#[test]
fn stop_cancels_actions_in_progress() {
    let mut s = Session::with_defaults();
    s.peripheral = CLUTCH;
    s.form(PoseKind::Fist, R, RIGHT_PALM, 20);
    s.peripheral.stop_asserted = true;
    let out = s.hold(&[toward(PoseKind::Fist, 1.0, R, RIGHT_PALM)], 3);
    assert_eq!(
        phases(&out, is_manipulation),
        vec![ActionPhase::End {
            reason: ActionEndReason::StopAsserted,
            outcome: ActionOutcome::Discarded
        }]
    );
    assert!(out.actions.contains(&Action::CancelAll {
        reason: ActionEndReason::StopAsserted
    }));
    // Gestures are still reported, not acting.
    assert!(out.gesture_events.iter().all(|e| !e.acting));
    assert_eq!(assert_actions_paired(&s.actions()), 0);
}

#[test]
fn open_palm_with_clutch_requests_a_halt_once_per_press() {
    let mut s = Session::with_defaults();
    s.peripheral = CLUTCH;
    s.form(PoseKind::Fist, R, RIGHT_PALM, 10);
    s.morph(PoseKind::Fist, R, RIGHT_PALM, 1.0, 0.5, 10);
    let open = toward(PoseKind::Flat, 0.0, R, RIGHT_PALM);
    let out = s.hold(&[open], 100);
    let halts = |o: &starkpel_gesture::StepOutput| {
        o.actions
            .iter()
            .filter(|a| {
                matches!(
                    a,
                    Action::Halt {
                        hand: Handedness::Right
                    }
                )
            })
            .count()
    };
    assert_eq!(halts(&out), 1);
    s.peripheral = IDLE;
    s.hold(&[open], 5);
    s.peripheral = CLUTCH;
    assert_eq!(halts(&s.hold(&[open], 20)), 1);
    // The halt also ends an action in progress: grab with the left hand, then open the right.
    let mut s = Session::with_defaults();
    s.peripheral = CLUTCH;
    let left_fist = toward(PoseKind::Fist, 1.0, Handedness::Left, LEFT_PALM);
    let right_neutral = toward(PoseKind::Flat, 0.5, R, RIGHT_PALM);
    s.hold(
        &[
            toward(PoseKind::Fist, 0.5, Handedness::Left, LEFT_PALM),
            right_neutral,
        ],
        60,
    );
    s.hold(&[left_fist, right_neutral], 10);
    let out = s.hold(&[left_fist, open], 40);
    assert!(out.actions.iter().any(|a| matches!(
        a.phase(),
        Some(ActionPhase::End {
            reason: ActionEndReason::UserHalt,
            ..
        })
    )));
}

/// Offset from the palm joint to the pinch point of the canonical pinch.
fn pinch_offset(hand: Handedness) -> Vec3 {
    let palm = Vec3::new(0.0, 0.3, -0.3);
    let joints = SynthHand::embedded().pose_joints(PoseKind::Pinch, hand, palm, Quat::IDENTITY);
    HandFeatures::compute(&joints, hand, Vec3::ZERO, &FeatureParams::DEFAULT)
        .unwrap()
        .pinch_point
        - palm
}

#[test]
fn two_hand_pinch_reproduces_scale_and_rotation() {
    let mut s = Session::with_defaults();
    s.peripheral = CLUTCH;
    let (ol, or) = (pinch_offset(Handedness::Left), pinch_offset(R));
    let mid = Vec3::new(0.0, 0.25, -0.3);
    let place = |sep: f32, angle: f32| {
        let u = Quat::from_rotation_y(angle) * Vec3::X;
        (mid - u * sep / 2.0 - ol, mid + u * sep / 2.0 - or)
    };
    let (l0, r0) = place(0.2, 0.0);
    let hands = |w: f32, l: Vec3, r: Vec3| {
        vec![
            toward(PoseKind::Pinch, w, Handedness::Left, l),
            toward(PoseKind::Pinch, w, R, r),
        ]
    };
    for _ in 0..60 {
        s.step(hands(0.5, l0, r0));
    }
    for k in 1..=10 {
        s.step(hands(0.5 + 0.05 * k as f32, l0, r0));
    }
    s.hold(&hands(1.0, l0, r0), 20);
    let begin = s.actions().into_iter().find(is_manipulation).unwrap();
    let Action::ModelManipulation {
        source: ManipulationSource::TwoHandPinch,
        phase: ActionPhase::Begin,
        pivot,
        ..
    } = begin
    else {
        panic!("{begin:?}");
    };
    let target_angle = 30f32.to_radians();
    for k in 1..=120 {
        let t = k as f32 / 120.0;
        let (l, r) = place(0.2 + 0.1 * t, target_angle * t);
        s.step(hands(1.0, l, r));
    }
    let (l1, r1) = place(0.3, target_angle);
    let out = s.hold(&hands(1.0, l1, r1), 120);
    let Some(Action::ModelManipulation { transform, .. }) =
        out.actions.iter().rev().find(|a| is_manipulation(a))
    else {
        panic!("no update");
    };
    assert!(
        (transform.scale - 1.5).abs() < 0.01,
        "scale {}",
        transform.scale
    );
    let expected = Quat::from_rotation_y(target_angle);
    assert!(
        transform.rotation.angle_between(expected) < 1f32.to_radians(),
        "rotation {:?}",
        transform.rotation
    );
    // The left pinch point is carried to its new place.
    let left0 = mid - Vec3::X * 0.1;
    let left1 = mid - Quat::from_rotation_y(target_angle) * Vec3::X * 0.15;
    assert!(transform.transform_point(left0).distance(left1) < 0.002);
    assert!(pivot.distance(mid) < 0.002);
    let last_event = s
        .engine
        .active_gestures()
        .into_iter()
        .find(|e| e.gesture() == GestureKind::TwoHandPinch)
        .unwrap();
    assert!(last_event.phase == GesturePhase::Update);
}

fn armed_session(tool: Tool) -> Session {
    let mut s = Session::with_defaults();
    s.set_tool(tool);
    s.absent(1);
    let destructive = tool.as_destructive().unwrap();
    let out = s.engine.arm(destructive, ArmingCause::Command).unwrap();
    s.command(out);
    assert_eq!(s.engine.armed(), Some(destructive));
    s.peripheral = CLUTCH;
    s
}

#[test]
fn resection_stroke_is_a_scaled_capsule_committed_on_release() {
    let mut s = armed_session(Tool::Resect);
    let is_resect = |a: &Action| matches!(a, Action::ResectStroke { .. });
    let out = s.form(PoseKind::Pinch, R, RIGHT_PALM, 10);
    assert_eq!(phases(&out, is_resect), {
        let mut v = vec![ActionPhase::Begin];
        v.extend(std::iter::repeat_n(
            ActionPhase::Update,
            phases(&out, is_resect).len() - 1,
        ));
        v
    });
    let d = Vec3::new(0.04, 0.0, -0.02);
    let out = s.drag(PoseKind::Pinch, R, RIGHT_PALM, RIGHT_PALM + d, 40, 120);
    let Some(Action::ResectStroke { capsule, .. }) =
        out.actions.iter().rev().find(|a| is_resect(a))
    else {
        panic!("no stroke");
    };
    let k = GestureConfig::default()
        .interaction
        .tools
        .resect
        .motion_scale;
    let pinch_now = s.engine.features(R).unwrap().pinch_point;
    // Exactly the scaled displacement of the pinch point...
    assert!((capsule.b - capsule.a).distance((pinch_now - capsule.a) * k) < 1e-6);
    // ...which is the scaled hand displacement once the filter has settled.
    assert!((capsule.b - capsule.a).distance(d * k) < 0.001);
    assert_eq!(capsule.radius_m, 0.003);
    assert!(capsule.contains((capsule.a + capsule.b) / 2.0 + Vec3::Y * 0.0029));
    // Release the pinch: committed, with a targeting record.
    let out = s.morph(PoseKind::Pinch, R, RIGHT_PALM + d, 1.0, 0.5, 10);
    let ends: Vec<ActionPhase> = phases(&out, is_resect)
        .into_iter()
        .filter(|p| p.is_end())
        .collect();
    assert_eq!(
        ends,
        vec![ActionPhase::End {
            reason: ActionEndReason::Released,
            outcome: ActionOutcome::Committed
        }]
    );
    assert_eq!(out.targeting.len(), 1);
    assert_eq!(out.targeting[0].kind, TargetingKind::ResectCommit);
    // A stroke interrupted by the clutch is discarded.
    s.morph(PoseKind::Pinch, R, RIGHT_PALM + d, 0.5, 1.0, 10);
    s.hold(&[toward(PoseKind::Pinch, 1.0, R, RIGHT_PALM + d)], 10);
    s.peripheral = IDLE;
    let out = s.step(vec![toward(PoseKind::Pinch, 1.0, R, RIGHT_PALM + d)]);
    assert_eq!(
        phases(&out, is_resect),
        vec![ActionPhase::End {
            reason: ActionEndReason::ClutchReleased,
            outcome: ActionOutcome::Discarded
        }]
    );
    assert_eq!(s.engine.metrics().cancellation_count(), 1);
}

#[test]
fn blade_sweep_emits_chained_quads_of_the_scaled_motion() {
    let mut s = armed_session(Tool::Incise);
    let is_blade = |a: &Action| matches!(a, Action::BladeSweep { .. });
    let out = s.form(PoseKind::Flat, R, RIGHT_PALM, 20);
    assert_eq!(phases(&out, is_blade).first(), Some(&ActionPhase::Begin));
    assert_eq!(out.targeting.len(), 1);
    let blade_length = s.engine.features(R).unwrap().blade.length();
    let depth = 0.03;
    let out = s.drag(
        PoseKind::Flat,
        R,
        RIGHT_PALM,
        RIGHT_PALM - Vec3::Y * depth,
        60,
        120,
    );
    let quads: Vec<_> = out
        .actions
        .iter()
        .filter_map(|a| match a {
            Action::BladeSweep { swept: Some(q), .. } => Some(*q),
            _ => None,
        })
        .collect();
    assert!(quads.len() > 10);
    for pair in quads.windows(2) {
        // The quads are chained: the end blade of one is the start blade of the next.
        assert_eq!(pair[0].corners[3], pair[1].corners[0]);
        assert_eq!(pair[0].corners[2], pair[1].corners[1]);
    }
    let min_step = GestureConfig::default().interaction.blade_min_step_m;
    for q in &quads {
        let moved = q.corners[0]
            .distance(q.corners[3])
            .max(q.corners[1].distance(q.corners[2]));
        assert!(moved >= min_step);
    }
    let k = GestureConfig::default()
        .interaction
        .tools
        .incise
        .motion_scale;
    let area: f32 = quads.iter().map(|q| q.area()).sum();
    let expected = blade_length * depth * k;
    assert!(
        (area - expected).abs() < 0.1 * expected,
        "area {area} vs {expected}"
    );
    let total = quads[0].corners[0].distance(quads[quads.len() - 1].corners[3]);
    assert!((total - depth * k).abs() < 0.001, "blade moved {total}");
}

#[test]
fn motion_scaling_is_applied_exactly_to_retraction() {
    for scale in [0.5f32, 0.25, 1.0] {
        let mut s = Session::with_defaults();
        s.engine.set_rehearsal_motion_scale(scale).unwrap();
        s.set_tool(Tool::Retract);
        s.peripheral = CLUTCH;
        let out = s.form(PoseKind::Pinch, R, RIGHT_PALM, 120);
        assert_eq!(out.targeting.len(), 1);
        assert_eq!(out.targeting[0].kind, TargetingKind::RetractGrab);
        assert_eq!(out.targeting[0].motion_scale, scale);
        let Some(Action::TissueGrab { target: before, .. }) = out
            .actions
            .iter()
            .rev()
            .find(|a| matches!(a, Action::TissueGrab { .. }))
            .copied()
        else {
            panic!("no retraction");
        };
        let d = Vec3::new(-0.02, 0.05, 0.01);
        let out = s.drag(PoseKind::Pinch, R, RIGHT_PALM, RIGHT_PALM + d, 50, 100);
        let Some(Action::TissueGrab { anchor, target, .. }) = out
            .actions
            .iter()
            .rev()
            .find(|a| matches!(a, Action::TissueGrab { .. }))
        else {
            panic!("no retraction update");
        };
        let pinch_now = s.engine.features(R).unwrap().pinch_point;
        assert!((*target - *anchor).distance((pinch_now - *anchor) * scale) < 1e-6);
        // Once the filter has settled, the target moved by the scaled hand displacement.
        assert!((*target - before).distance(d * scale) < 0.001);
    }
    assert!(Session::with_defaults()
        .engine
        .set_rehearsal_motion_scale(1.5)
        .is_err());
}

#[test]
fn measure_places_at_the_snapped_aim_and_records_targeting() {
    let mut s = Session::with_defaults();
    s.set_tool(Tool::Measure);
    s.peripheral = CLUTCH;
    // Surface 3 mm under the index tip of the pointing hand.
    let joints = SynthHand::embedded().pose_joints(PoseKind::Point, R, RIGHT_PALM, Quat::IDENTITY);
    let tip = HandFeatures::compute(&joints, R, Vec3::ZERO, &FeatureParams::DEFAULT)
        .unwrap()
        .index_tip;
    let floor = Plane3::new(tip - Vec3::Y * 0.003, Vec3::Y).unwrap();
    s.engine
        .set_target(Some(tip - Vec3::Y * 0.003 + Vec3::X * 0.002));
    for _ in 0..60 {
        s.step_with(
            Some(vec![toward(PoseKind::Point, 0.5, R, RIGHT_PALM)]),
            Some(&floor),
        );
    }
    for k in 1..=10 {
        let h = toward(PoseKind::Point, 0.5 + 0.05 * k as f32, R, RIGHT_PALM);
        s.step_with(Some(vec![h]), Some(&floor));
    }
    for _ in 0..120 {
        s.step_with(
            Some(vec![toward(PoseKind::Point, 1.0, R, RIGHT_PALM)]),
            Some(&floor),
        );
    }
    let cursor = s.engine.cursor(R).unwrap();
    assert!(cursor.active && cursor.snapped);
    assert!(floor.signed_distance(cursor.position).abs() < 1e-6);
    // From pointing to pinching: the point is placed at the aim.
    let mut placed = Vec::new();
    let mut records = Vec::new();
    for k in 1..=30 {
        let w = (k as f32 / 10.0).min(1.0);
        let joints = SynthHand::embedded().interpolate(
            R,
            &starkpel_core::synth_hand::PosePlacement {
                kind: PoseKind::Point,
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
        let h = starkpel_core::hand::Hand::from_vec3(R, 1.0, &joints);
        let out = s.step_with(Some(vec![h]), Some(&floor));
        placed.extend(
            out.actions
                .iter()
                .filter(|a| matches!(a, Action::PlaceMeasurePoint { .. }))
                .copied(),
        );
        records.extend(out.targeting);
    }
    assert_eq!(placed.len(), 1, "{:?}", s.actions());
    let Action::PlaceMeasurePoint { point, snapped, .. } = placed[0] else {
        unreachable!()
    };
    assert!(snapped);
    assert!(point.distance(cursor.position) < 1e-3);
    assert_eq!(records.len(), 1);
    let r = records[0];
    assert_eq!(r.kind, TargetingKind::MeasurePoint);
    assert!((r.surface_distance_m.unwrap() - 0.003).abs() < 5e-4);
    assert!(r.target_distance_m.unwrap() < 0.004);
    assert!(r.time_since_gesture_start_s > 0.5);
    assert!(r.tremor_rms_m.is_some() && r.jitter_std_m.is_some());
    for sample in r.to_metric_samples() {
        starkpel_core::Validate::validate(&sample).unwrap();
    }
}

#[test]
fn tracking_loss_ends_actions_and_recovery_does_not_resume() {
    let mut s = Session::with_defaults();
    s.set_tool(Tool::Retract);
    s.peripheral = CLUTCH;
    s.form(PoseKind::Pinch, R, RIGHT_PALM, 10);
    let out = s.absent(12);
    let is_grab = |a: &Action| matches!(a, Action::TissueGrab { .. });
    assert_eq!(
        phases(&out, is_grab),
        vec![ActionPhase::End {
            reason: ActionEndReason::TrackingLost,
            outcome: ActionOutcome::Discarded
        }]
    );
    assert!(out
        .actions
        .contains(&Action::TrackingLost { hand: Some(R) }));
    assert!(out.actions.contains(&Action::TrackingLost { hand: None }));
    assert_eq!(s.engine.metrics().cancellation_count(), 1);
    // The hand comes back still pinching: the pinch is recognized again but does not act.
    let out = s.hold(&[toward(PoseKind::Pinch, 1.0, R, RIGHT_PALM)], 80);
    assert!(out
        .gesture_events
        .iter()
        .any(|e| e.phase == GesturePhase::Start && e.gesture() == GestureKind::Pinch));
    assert!(!out.actions.iter().any(Action::modifies_scene));
    // Releasing and pinching again acts.
    s.morph(PoseKind::Pinch, R, RIGHT_PALM, 1.0, 0.5, 10);
    let out = s.morph(PoseKind::Pinch, R, RIGHT_PALM, 0.5, 1.0, 10);
    let more = s.hold(&[toward(PoseKind::Pinch, 1.0, R, RIGHT_PALM)], 10);
    assert!(out.actions.iter().chain(&more.actions).any(is_grab));
}
