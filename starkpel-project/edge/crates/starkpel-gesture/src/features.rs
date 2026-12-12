//! Features of one hand, computed from its 26 joint positions (table frame, metres).
//!
//! Definitions follow `contracts/vectors/hand-poses.json` (`feature_definitions`) and
//! `contracts/specs/coordinate-frames.md`, section 8: pinch aperture between `thumb_tip` and
//! `index_tip`, extension ratio from the knuckle to the tip, palm normal rule. The functions of
//! `starkpel_core::synth_hand` that implement those definitions are reused, not rewritten.
//!
//! Every distance used by a recognizer threshold is divided by the **hand scale**, the mean
//! distance from the wrist to the four knuckles (proximal joints of index, middle, ring and
//! little). Those segments are rigid, so the scale does not depend on the pose; for the
//! canonical synthetic hand it is 0.0925 m.

use glam::{Mat3, Quat, Vec3};
use serde::{Deserialize, Serialize};
use starkpel_core::hand::{Finger, HandJoint, Handedness, JOINT_COUNT};
use starkpel_core::math::Segment3;
use starkpel_core::synth_hand::{extension_ratio, palm_normal};
use thiserror::Error;

use crate::config::{ensure, in_range, ConfigError};

/// Why features cannot be computed for a set of joints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FeatureError {
    /// A coordinate is NaN or infinite.
    #[error("a joint coordinate is not finite")]
    NonFinite,
    /// The palm joints are (nearly) coincident or collinear: no scale, normal or orientation.
    #[error("degenerate hand geometry")]
    Degenerate,
}

/// Parameters of the continuous strengths.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FeatureParams {
    /// Relative pinch aperture at which the pinch strength is 0 (the release threshold).
    pub pinch_open_rel: f32,
    /// Relative pinch aperture at which the pinch strength reaches 1.
    pub pinch_closed_rel: f32,
    /// Extension ratio of a finger counted as fully open for the grip strength.
    pub grip_open_extension: f32,
    /// Extension ratio of a finger counted as fully curled for the grip strength.
    pub grip_closed_extension: f32,
}

impl FeatureParams {
    /// Default values (provisional). `pinch_open_rel` equals the release threshold of the
    /// pinch recognizer; `pinch_closed_rel` and `grip_closed_extension` are the values of the
    /// canonical `pinch` and `fist` poses, rounded.
    pub const DEFAULT: FeatureParams = FeatureParams {
        pinch_open_rel: 0.32,
        pinch_closed_rel: 0.06,
        grip_open_extension: 1.0,
        grip_closed_extension: 0.36,
    };

    /// Checks ranges and order.
    pub fn validate(&self) -> Result<(), ConfigError> {
        ensure(
            in_range(f64::from(self.pinch_closed_rel), 0.0, 10.0),
            "features.pinch_closed_rel",
            "must be finite and in [0, 10]",
        )?;
        ensure(
            in_range(f64::from(self.pinch_open_rel), 0.0, 10.0)
                && self.pinch_open_rel > self.pinch_closed_rel,
            "features.pinch_open_rel",
            "must be finite, at most 10 and greater than pinch_closed_rel",
        )?;
        ensure(
            in_range(f64::from(self.grip_closed_extension), 0.0, 1.0),
            "features.grip_closed_extension",
            "must be in [0, 1]",
        )?;
        ensure(
            in_range(f64::from(self.grip_open_extension), 0.0, 1.0)
                && self.grip_open_extension > self.grip_closed_extension,
            "features.grip_open_extension",
            "must be in [0, 1] and greater than grip_closed_extension",
        )
    }
}

impl Default for FeatureParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The four long fingers, used by the grip strength and the flatness.
const LONG_FINGERS: [Finger; 4] = [Finger::Index, Finger::Middle, Finger::Ring, Finger::Little];

/// Knuckles used for the hand scale.
const KNUCKLES: [HandJoint; 4] = [
    HandJoint::IndexProximal,
    HandJoint::MiddleProximal,
    HandJoint::RingProximal,
    HandJoint::LittleProximal,
];

/// Features of one hand in one frame.
///
/// Scalar features (distances divided by the scale, ratios, strengths) do not change under a
/// rigid motion of the hand nor under the left/right reflection; vector features move with the
/// hand.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HandFeatures {
    /// Which hand.
    pub handedness: Handedness,
    /// Mean wrist-to-knuckle distance, metres.
    pub scale_m: f32,
    /// Distance between `thumb_tip` and `index_tip`, metres.
    pub pinch_aperture_m: f32,
    /// `pinch_aperture_m / scale_m`.
    pub pinch_aperture_rel: f32,
    /// 0 at or above the release aperture, 1 at or below the closed aperture.
    pub pinch_strength: f32,
    /// Mean curl of the four long fingers: 0 open hand, 1 closed fist.
    pub grip_strength: f32,
    /// Extension ratio of each finger, thumb first (1 = straight).
    pub extension: [f32; 5],
    /// Standard deviation of the distances of the long-finger joints to the palm plane,
    /// divided by the scale: 0 for a perfectly flat hand.
    pub flatness_deviation_rel: f32,
    /// The `palm` joint, metres.
    pub palm_position: Vec3,
    /// Unit vector out of the palm (contract rule).
    pub palm_normal: Vec3,
    /// Velocity of the palm joint, m/s (zero when unknown).
    pub palm_velocity: Vec3,
    /// Unit direction from the wrist to the middle knuckle, orthogonal to the palm normal.
    pub forward: Vec3,
    /// Rotation that takes the canonical hand frame (palm towards -Y, fingers towards -Z) to
    /// this hand. Built from rigid joints only, so it does not change with the finger pose.
    pub orientation: Quat,
    /// Midpoint between `thumb_tip` and `index_tip`.
    pub pinch_point: Vec3,
    /// The `index_tip` joint.
    pub index_tip: Vec3,
    /// Unit direction from `index_proximal` to `index_tip` (contract `point.direction`).
    pub index_direction: Vec3,
    /// Unit in-plane direction from the wrist to `middle_tip` (contract `flat_hand.direction`).
    pub finger_direction: Vec3,
    /// Ulnar edge of the hand, from `little_metacarpal` to `little_tip`: the blade of the
    /// incision tool.
    pub blade: Segment3,
}

impl HandFeatures {
    /// Computes the features of a hand. `palm_velocity` comes from the tracker (it needs the
    /// previous frame).
    pub fn compute(
        joints: &[Vec3; JOINT_COUNT],
        handedness: Handedness,
        palm_velocity: Vec3,
        params: &FeatureParams,
    ) -> Result<HandFeatures, FeatureError> {
        if joints.iter().any(|j| !j.is_finite()) {
            return Err(FeatureError::NonFinite);
        }
        let at = |joint: HandJoint| joints[joint.index()];
        let wrist = at(HandJoint::Wrist);
        let scale = KNUCKLES.iter().map(|&k| at(k).distance(wrist)).sum::<f32>() / 4.0;
        if !(scale.is_finite() && scale > 1e-4) {
            return Err(FeatureError::Degenerate);
        }
        let normal = palm_normal(joints, handedness).ok_or(FeatureError::Degenerate)?;
        let forward = (at(HandJoint::MiddleProximal) - wrist)
            .reject_from_normalized(normal)
            .try_normalize()
            .ok_or(FeatureError::Degenerate)?;
        // Canonical axes: X = normal x forward, Y = -normal, Z = -forward (right-handed).
        let basis = Mat3::from_cols(normal.cross(forward), -normal, -forward);
        let orientation = Quat::from_mat3(&basis).normalize();
        if !orientation.is_finite() {
            return Err(FeatureError::Degenerate);
        }

        let thumb_tip = at(HandJoint::ThumbTip);
        let index_tip = at(HandJoint::IndexTip);
        let aperture = thumb_tip.distance(index_tip);
        let aperture_rel = aperture / scale;
        let pinch_strength = ramp(aperture_rel, params.pinch_open_rel, params.pinch_closed_rel);

        let extension = Finger::ALL.map(|finger| extension_ratio(joints, finger));
        let grip_strength = LONG_FINGERS
            .iter()
            .map(|&finger| {
                ramp(
                    extension[finger_index(finger)],
                    params.grip_open_extension,
                    params.grip_closed_extension,
                )
            })
            .sum::<f32>()
            / 4.0;

        let palm = at(HandJoint::Palm);
        let distances: Vec<f32> = LONG_FINGERS
            .iter()
            .flat_map(|finger| finger.joints().iter())
            .map(|&joint| (at(joint) - palm).dot(normal))
            .collect();
        let mean = distances.iter().sum::<f32>() / distances.len() as f32;
        let variance = distances
            .iter()
            .map(|d| (d - mean) * (d - mean))
            .sum::<f32>()
            / distances.len() as f32;
        let flatness_deviation_rel = variance.sqrt() / scale;

        let index_direction = (index_tip - at(HandJoint::IndexProximal))
            .try_normalize()
            .unwrap_or(-forward);
        let finger_direction = (at(HandJoint::MiddleTip) - wrist)
            .reject_from_normalized(normal)
            .try_normalize()
            .unwrap_or(-forward);

        Ok(HandFeatures {
            handedness,
            scale_m: scale,
            pinch_aperture_m: aperture,
            pinch_aperture_rel: aperture_rel,
            pinch_strength,
            grip_strength,
            extension,
            flatness_deviation_rel,
            palm_position: palm,
            palm_normal: normal,
            palm_velocity: if palm_velocity.is_finite() {
                palm_velocity
            } else {
                Vec3::ZERO
            },
            forward,
            orientation,
            pinch_point: (thumb_tip + index_tip) * 0.5,
            index_tip,
            index_direction,
            finger_direction,
            blade: Segment3::new(at(HandJoint::LittleMetacarpal), at(HandJoint::LittleTip)),
        })
    }

    /// Extension ratio of one finger.
    #[must_use]
    pub fn extension_of(&self, finger: Finger) -> f32 {
        self.extension[finger_index(finger)]
    }
}

/// Index of a finger in [`Finger::ALL`] (thumb first).
#[must_use]
pub const fn finger_index(finger: Finger) -> usize {
    match finger {
        Finger::Thumb => 0,
        Finger::Index => 1,
        Finger::Middle => 2,
        Finger::Ring => 3,
        Finger::Little => 4,
    }
}

/// Linear ramp clamped to [0, 1]: 0 at `zero_at`, 1 at `one_at` (either order).
fn ramp(value: f32, zero_at: f32, one_at: f32) -> f32 {
    let span = one_at - zero_at;
    if span == 0.0 || !value.is_finite() {
        return 0.0;
    }
    ((value - zero_at) / span).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use starkpel_core::synth_hand::{PoseKind, SynthHand};

    fn features(kind: PoseKind, handedness: Handedness) -> HandFeatures {
        let joints =
            SynthHand::embedded().pose_joints(kind, handedness, Vec3::ZERO, Quat::IDENTITY);
        HandFeatures::compute(&joints, handedness, Vec3::ZERO, &FeatureParams::DEFAULT).unwrap()
    }

    #[test]
    fn canonical_scale_and_orientation() {
        for &kind in PoseKind::ALL {
            for &handedness in Handedness::ALL {
                let f = features(kind, handedness);
                assert!((f.scale_m - 0.0925).abs() < 1e-3, "{kind}: {}", f.scale_m);
                // The canonical hand has (nearly) the identity orientation: the palm normal of
                // the vector is tilted by about 2.5 degrees.
                assert!(f.orientation.angle_between(Quat::IDENTITY) < 0.06, "{kind}");
                assert!(f.palm_normal.y < -0.99);
                assert!(f.forward.z < -0.99);
            }
        }
    }

    #[test]
    fn ramp_is_clamped_and_safe() {
        assert_eq!(ramp(0.5, 0.0, 1.0), 0.5);
        assert_eq!(ramp(-1.0, 0.0, 1.0), 0.0);
        assert_eq!(ramp(0.0, 1.0, 0.0), 1.0);
        assert_eq!(ramp(0.3, 0.3, 0.3), 0.0);
        assert_eq!(ramp(f32::NAN, 0.0, 1.0), 0.0);
    }

    #[test]
    fn degenerate_inputs_are_errors() {
        let params = FeatureParams::DEFAULT;
        let zero = [Vec3::ZERO; JOINT_COUNT];
        assert_eq!(
            HandFeatures::compute(&zero, Handedness::Right, Vec3::ZERO, &params),
            Err(FeatureError::Degenerate)
        );
        let mut bad = SynthHand::embedded().pose_joints(
            PoseKind::Open,
            Handedness::Right,
            Vec3::ZERO,
            Quat::IDENTITY,
        );
        bad[3].x = f32::NAN;
        assert_eq!(
            HandFeatures::compute(&bad, Handedness::Right, Vec3::ZERO, &params),
            Err(FeatureError::NonFinite)
        );
        // Collinear palm: every joint on the X axis.
        let line: [Vec3; JOINT_COUNT] =
            std::array::from_fn(|i| Vec3::new(i as f32 * 0.01, 0.0, 0.0));
        assert_eq!(
            HandFeatures::compute(&line, Handedness::Left, Vec3::ZERO, &params),
            Err(FeatureError::Degenerate)
        );
    }
}
