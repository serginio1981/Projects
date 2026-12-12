//! Hand features: canonical poses on the expected side of every threshold, invariance to rigid
//! motions and to the left/right reflection.

mod common;

use glam::{Quat, Vec3};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use starkpel_core::hand::{Finger, Handedness};
use starkpel_core::synth_hand::{PoseKind, SynthHand};
use starkpel_gesture::{FeatureParams, HandFeatures, RecognizerConfig};

fn features_at(kind: PoseKind, hand: Handedness, position: Vec3, rotation: Quat) -> HandFeatures {
    let joints = SynthHand::embedded().pose_joints(kind, hand, position, rotation);
    HandFeatures::compute(&joints, hand, Vec3::ZERO, &FeatureParams::DEFAULT).unwrap()
}

fn features(kind: PoseKind, hand: Handedness) -> HandFeatures {
    features_at(kind, hand, Vec3::new(0.0, 0.3, -0.3), Quat::IDENTITY)
}

#[test]
fn canonical_poses_on_the_expected_side_of_each_threshold() {
    let c = RecognizerConfig::DEFAULT;
    for hand in Handedness::ALL.iter().copied() {
        let open = features(PoseKind::Open, hand);
        let pinch = features(PoseKind::Pinch, hand);
        let fist = features(PoseKind::Fist, hand);
        let point = features(PoseKind::Point, hand);
        let flat = features(PoseKind::Flat, hand);

        // Pinch aperture and strength.
        assert!(pinch.pinch_aperture_rel <= c.pinch_enter_rel);
        assert!(pinch.pinch_strength > 0.95);
        for f in [&open, &fist, &point, &flat] {
            assert!(f.pinch_aperture_rel >= c.pinch_exit_rel, "{f:?}");
        }
        assert!(open.pinch_strength < 0.05);

        // Grip and extension.
        assert!(fist.grip_strength > 0.9);
        assert!(open.grip_strength < 0.05 && flat.grip_strength < 0.05);
        for finger in [Finger::Index, Finger::Middle, Finger::Ring, Finger::Little] {
            assert!(fist.extension_of(finger) <= c.grab_enter_extension);
        }
        for f in [&open, &flat] {
            assert!(f.extension.iter().all(|&e| e >= c.extended_enter), "{f:?}");
        }
        assert!(point.extension_of(Finger::Index) >= c.point_index_enter);
        for finger in [Finger::Middle, Finger::Ring, Finger::Little] {
            assert!(point.extension_of(finger) <= c.point_others_enter);
        }

        // Flat hand versus open palm.
        assert!(flat.pinch_aperture_rel <= c.flat_aperture_enter_rel);
        assert!(flat.flatness_deviation_rel <= c.flat_deviation_enter_rel);
        assert!(open.pinch_aperture_rel >= c.open_aperture_enter_rel);
        assert!(fist.flatness_deviation_rel > c.flat_deviation_exit_rel);

        // Directions of the canonical frame: palm down (-Y), fingers towards -Z.
        assert!(
            flat.palm_normal.dot(Vec3::NEG_Y) > 0.95,
            "{:?}",
            flat.palm_normal
        );
        assert!(flat.finger_direction.dot(Vec3::NEG_Z) > 0.95);
        assert!(point.index_direction.dot(Vec3::NEG_Z) > 0.9);
        assert!((open.scale_m - 0.0925).abs() < 0.002);
        // Blade along the ulnar edge: from the little-finger knuckle towards the fingers.
        assert!(flat.blade.length() > 0.05);
    }
}

#[test]
fn features_are_invariant_to_rigid_motions() {
    let mut rng = ChaCha8Rng::seed_from_u64(3);
    for kind in PoseKind::ALL.iter().copied() {
        let base = features(kind, Handedness::Right);
        for _ in 0..20 {
            let axis = Vec3::new(
                rng.gen_range(-1.0..1.0),
                rng.gen_range(-1.0..1.0),
                rng.gen_range(-1.0..1.0),
            )
            .try_normalize()
            .unwrap_or(Vec3::Y);
            let rotation = Quat::from_axis_angle(axis, rng.gen_range(-3.1..3.1));
            let position = Vec3::new(
                rng.gen_range(-0.5..0.5),
                rng.gen_range(0.0..0.8),
                rng.gen_range(-0.8..0.0),
            );
            let moved = features_at(kind, Handedness::Right, position, rotation);
            let scalars = |f: &HandFeatures| {
                let mut v = vec![
                    f.scale_m,
                    f.pinch_aperture_m,
                    f.pinch_aperture_rel,
                    f.pinch_strength,
                    f.grip_strength,
                    f.flatness_deviation_rel,
                ];
                v.extend_from_slice(&f.extension);
                v
            };
            for (a, b) in scalars(&base).iter().zip(scalars(&moved)) {
                assert!((a - b).abs() < 2e-4, "{kind}: {a} vs {b}");
            }
            // Vectors rotate with the hand; points follow the rigid motion.
            let base_rel = base.palm_position - Vec3::new(0.0, 0.3, -0.3);
            assert!((rotation * base.palm_normal).distance(moved.palm_normal) < 1e-3);
            assert!((rotation * base.finger_direction).distance(moved.finger_direction) < 1e-3);
            assert!((position + rotation * base_rel).distance(moved.palm_position) < 1e-4);
            let pinch_rel = base.pinch_point - Vec3::new(0.0, 0.3, -0.3);
            assert!((position + rotation * pinch_rel).distance(moved.pinch_point) < 1e-4);
            assert!(
                (moved.orientation * base.orientation.inverse()).angle_between(rotation) < 2e-3
            );
        }
    }
}

#[test]
fn features_are_invariant_to_left_right_reflection() {
    let mirror = |v: Vec3| Vec3::new(-v.x, v.y, v.z);
    for kind in PoseKind::ALL.iter().copied() {
        let right_joints = SynthHand::embedded().pose_joints(
            kind,
            Handedness::Right,
            Vec3::new(0.1, 0.3, -0.3),
            Quat::from_rotation_y(0.4),
        );
        let mirrored: Vec<Vec3> = right_joints.iter().map(|j| mirror(*j)).collect();
        let mirrored: [Vec3; 26] = mirrored.try_into().unwrap();
        let right = HandFeatures::compute(
            &right_joints,
            Handedness::Right,
            Vec3::ZERO,
            &FeatureParams::DEFAULT,
        )
        .unwrap();
        let left = HandFeatures::compute(
            &mirrored,
            Handedness::Left,
            Vec3::ZERO,
            &FeatureParams::DEFAULT,
        )
        .unwrap();
        assert!((right.pinch_aperture_rel - left.pinch_aperture_rel).abs() < 1e-5);
        assert!((right.flatness_deviation_rel - left.flatness_deviation_rel).abs() < 1e-5);
        assert!((right.grip_strength - left.grip_strength).abs() < 1e-5);
        for (a, b) in right.extension.iter().zip(left.extension) {
            assert!((a - b).abs() < 1e-5);
        }
        assert!(
            mirror(right.palm_normal).distance(left.palm_normal) < 1e-5,
            "{kind}"
        );
        assert!(mirror(right.finger_direction).distance(left.finger_direction) < 1e-5);
        assert!(mirror(right.pinch_point).distance(left.pinch_point) < 1e-6);
        // The synthetic left hand is the mirror of the right one.
        let synth_left = features_at(
            kind,
            Handedness::Left,
            Vec3::new(-0.1, 0.3, -0.3),
            Quat::from_rotation_y(-0.4),
        );
        assert!(synth_left.palm_normal.distance(left.palm_normal) < 1e-4);
    }
}
