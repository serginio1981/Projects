//! Synthetic hand (`vectors/hand-poses.json`, `specs/coordinate-frames.md`, section 8.3).
//!
//! The canonical poses are data, not code: they are read from the contract vector, which is
//! embedded in the binary. The model is a simple parametric hand; it is not anatomical data.
//!
//! Canonical frame: origin at the palm joint, palm facing -Y, extended fingers pointing to -Z,
//! thumb of the right hand on the -X side. The canonical left hand is the mirror image
//! `(x, y, z) -> (-x, y, z)`. A hand is placed in the table frame with
//! `joint[i] = position + rotate(orientation, canonical[i])`: mirror first, then rotate, then
//! translate.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use glam::{DQuat, DVec3, Quat, Vec3};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::hand::{Finger, Hand, HandJoint, Handedness, JOINT_COUNT};
use crate::math::slerp_shortest_f64;

/// The contract vector with the canonical poses, embedded at compile time.
pub const HAND_POSES_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../contracts/vectors/hand-poses.json"
));

str_enum! {
    /// The five canonical poses.
    pub enum PoseKind {
        Open => "open",
        Pinch => "pinch",
        Fist => "fist",
        Point => "point",
        Flat => "flat",
    }
}

/// Joint positions of a hand in its canonical frame, metres.
pub type CanonicalPose = [Vec3; JOINT_COUNT];

/// Joint positions of a hand in the table frame, metres.
pub type PlacedJoints = [Vec3; JOINT_COUNT];

/// The rigid segments of the synthetic hand: palm to wrist, wrist to each metacarpal joint and
/// the consecutive joints of each finger. Their lengths do not depend on the pose.
pub const BONES: [(HandJoint, HandJoint); 25] = {
    use HandJoint as J;
    [
        (J::Palm, J::Wrist),
        (J::Wrist, J::ThumbMetacarpal),
        (J::ThumbMetacarpal, J::ThumbProximal),
        (J::ThumbProximal, J::ThumbDistal),
        (J::ThumbDistal, J::ThumbTip),
        (J::Wrist, J::IndexMetacarpal),
        (J::IndexMetacarpal, J::IndexProximal),
        (J::IndexProximal, J::IndexIntermediate),
        (J::IndexIntermediate, J::IndexDistal),
        (J::IndexDistal, J::IndexTip),
        (J::Wrist, J::MiddleMetacarpal),
        (J::MiddleMetacarpal, J::MiddleProximal),
        (J::MiddleProximal, J::MiddleIntermediate),
        (J::MiddleIntermediate, J::MiddleDistal),
        (J::MiddleDistal, J::MiddleTip),
        (J::Wrist, J::RingMetacarpal),
        (J::RingMetacarpal, J::RingProximal),
        (J::RingProximal, J::RingIntermediate),
        (J::RingIntermediate, J::RingDistal),
        (J::RingDistal, J::RingTip),
        (J::Wrist, J::LittleMetacarpal),
        (J::LittleMetacarpal, J::LittleProximal),
        (J::LittleProximal, J::LittleIntermediate),
        (J::LittleIntermediate, J::LittleDistal),
        (J::LittleDistal, J::LittleTip),
    ]
};

/// Why a hand-poses document cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SynthHandError {
    /// The document is not strict JSON or lacks the expected members.
    #[error("hand poses document is not usable JSON: {0}")]
    Json(String),
    /// The document parsed but its content does not follow the contract.
    #[error("hand poses document is inconsistent: {0}")]
    Content(String),
}

/// One state of a hand track: a canonical pose placed in the table frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PosePlacement {
    /// Canonical pose.
    pub kind: PoseKind,
    /// Position of the palm joint, metres, table frame.
    pub position: Vec3,
    /// Orientation of the hand; identity = palm down, fingers towards -Z.
    pub orientation: Quat,
}

#[derive(Deserialize, Serialize)]
struct PosesFile {
    units: String,
    joint_names: Vec<String>,
    right: BTreeMap<String, PoseEntry>,
}

#[derive(Deserialize, Serialize)]
struct PoseEntry {
    joints: Vec<[f64; 3]>,
}

/// The canonical synthetic hand in its five poses.
#[derive(Debug, Clone, PartialEq)]
pub struct SynthHand {
    /// Right-hand poses, indexed in the order of [`PoseKind::ALL`], double precision.
    right: [[DVec3; JOINT_COUNT]; 5],
}

fn pose_index(kind: PoseKind) -> usize {
    match kind {
        PoseKind::Open => 0,
        PoseKind::Pinch => 1,
        PoseKind::Fist => 2,
        PoseKind::Point => 3,
        PoseKind::Flat => 4,
    }
}

impl SynthHand {
    /// Reads the canonical poses from the text of `vectors/hand-poses.json`.
    ///
    /// Checks what the rest of the code relies on: metres, the 26 joint names in contract
    /// order, the five poses with 26 finite joints each and the palm joint at the origin.
    pub fn from_json(text: &str) -> Result<Self, SynthHandError> {
        let file: PosesFile =
            crate::strict_json::from_str(text).map_err(|e| SynthHandError::Json(e.to_string()))?;
        if file.units != "m" {
            return Err(SynthHandError::Content(format!(
                "units must be \"m\", found {:?}",
                file.units
            )));
        }
        let expected: Vec<&str> = HandJoint::ALL.iter().map(|j| j.name()).collect();
        if file.joint_names != expected {
            return Err(SynthHandError::Content(
                "joint_names differ from the contract joint order".to_owned(),
            ));
        }
        let mut right = [[DVec3::ZERO; JOINT_COUNT]; 5];
        for &kind in PoseKind::ALL {
            let entry = file.right.get(kind.as_str()).ok_or_else(|| {
                SynthHandError::Content(format!("pose `{kind}` is missing under `right`"))
            })?;
            if entry.joints.len() != JOINT_COUNT {
                return Err(SynthHandError::Content(format!(
                    "pose `{kind}` has {} joints instead of {JOINT_COUNT}",
                    entry.joints.len()
                )));
            }
            let slot = &mut right[pose_index(kind)];
            for (dst, src) in slot.iter_mut().zip(&entry.joints) {
                let v = DVec3::from_array(*src);
                // A hand larger than a metre is a unit mistake, not a hand.
                if !v.is_finite() || v.abs().max_element() > 1.0 {
                    return Err(SynthHandError::Content(format!(
                        "pose `{kind}` has a joint outside the plausible range"
                    )));
                }
                *dst = v;
            }
            if slot[HandJoint::Palm.index()].length() > 1e-9 {
                return Err(SynthHandError::Content(format!(
                    "pose `{kind}` does not have the palm joint at the origin"
                )));
            }
        }
        Ok(Self { right })
    }

    /// The poses of the embedded contract vector.
    #[must_use]
    pub fn embedded() -> &'static SynthHand {
        static EMBEDDED: OnceLock<SynthHand> = OnceLock::new();
        EMBEDDED.get_or_init(|| {
            // Invariant: `HAND_POSES_JSON` is a compile-time constant taken from the contracts
            // directory, and the unit tests of this module parse it. A failure here means the
            // crate was built against a broken contract, which no caller can recover from.
            #[allow(clippy::expect_used)]
            SynthHand::from_json(HAND_POSES_JSON)
                .expect("embedded contracts/vectors/hand-poses.json is valid")
        })
    }

    fn canonical_f64(&self, kind: PoseKind, handedness: Handedness) -> [DVec3; JOINT_COUNT] {
        let right = self.right[pose_index(kind)];
        match handedness {
            Handedness::Right => right,
            Handedness::Left => right.map(|j| DVec3::new(-j.x, j.y, j.z)),
        }
    }

    /// Joints of a pose in the canonical frame; the left hand is the mirrored right hand.
    #[must_use]
    pub fn canonical(&self, kind: PoseKind, handedness: Handedness) -> CanonicalPose {
        self.canonical_f64(kind, handedness).map(|j| j.as_vec3())
    }

    /// Joints of a pose placed in the table frame.
    #[must_use]
    pub fn pose_joints(
        &self,
        kind: PoseKind,
        handedness: Handedness,
        position: Vec3,
        orientation: Quat,
    ) -> PlacedJoints {
        place_f64(
            &self.canonical_f64(kind, handedness),
            position.as_dvec3(),
            orientation.as_dquat().normalize(),
        )
    }

    /// A hand in a canonical pose placed in the table frame, with confidence 1.
    #[must_use]
    pub fn pose(
        &self,
        kind: PoseKind,
        handedness: Handedness,
        position: Vec3,
        orientation: Quat,
    ) -> Hand {
        Hand::from_vec3(
            handedness,
            1.0,
            &self.pose_joints(kind, handedness, position, orientation),
        )
    }

    /// Joints of the blend between two placements with weight `w` in [0, 1].
    ///
    /// As the input-script contract defines it, three things are blended separately: the
    /// canonical joints (linear, joint by joint, after mirroring for the left hand), the
    /// position (linear) and the orientation (spherical, shortest arc, normalised). `w` = 0
    /// gives exactly `a` and `w` = 1 exactly `b`.
    #[must_use]
    pub fn interpolate(
        &self,
        handedness: Handedness,
        a: &PosePlacement,
        b: &PosePlacement,
        w: f32,
    ) -> PlacedJoints {
        self.interpolate_f64(handedness, a, b, f64::from(w))
    }

    /// [`SynthHand::interpolate`] with a double-precision weight, as the script expansion
    /// computes it. `w` is clamped to [0, 1]; a NaN weight is treated as 0.
    #[must_use]
    pub fn interpolate_f64(
        &self,
        handedness: Handedness,
        a: &PosePlacement,
        b: &PosePlacement,
        w: f64,
    ) -> PlacedJoints {
        let w = if w.is_nan() { 0.0 } else { w.clamp(0.0, 1.0) };
        let ca = self.canonical_f64(a.kind, handedness);
        let cb = self.canonical_f64(b.kind, handedness);
        let mut canonical = [DVec3::ZERO; JOINT_COUNT];
        for (dst, (ja, jb)) in canonical.iter_mut().zip(ca.iter().zip(&cb)) {
            *dst = lerp_f64(*ja, *jb, w);
        }
        let position = lerp_f64(a.position.as_dvec3(), b.position.as_dvec3(), w);
        let orientation = slerp_shortest_f64(a.orientation.as_dquat(), b.orientation.as_dquat(), w);
        place_f64(&canonical, position, orientation)
    }
}

/// `a (1 - w) + b w`: exact at both ends.
fn lerp_f64(a: DVec3, b: DVec3, w: f64) -> DVec3 {
    a * (1.0 - w) + b * w
}

fn place_f64(
    canonical: &[DVec3; JOINT_COUNT],
    position: DVec3,
    orientation: DQuat,
) -> PlacedJoints {
    canonical.map(|c| (position + orientation * c).as_vec3())
}

/// Mirror image of a canonical pose across the YZ plane (left-hand rule of the contract).
#[must_use]
pub fn mirror(pose: &CanonicalPose) -> CanonicalPose {
    pose.map(|j| Vec3::new(-j.x, j.y, j.z))
}

/// Linear blend of two canonical poses, joint by joint.
#[must_use]
pub fn blend(a: &CanonicalPose, b: &CanonicalPose, w: f32) -> CanonicalPose {
    let w = f64::from(w.clamp(0.0, 1.0));
    let mut out = [Vec3::ZERO; JOINT_COUNT];
    for (dst, (ja, jb)) in out.iter_mut().zip(a.iter().zip(b)) {
        *dst = lerp_f64(ja.as_dvec3(), jb.as_dvec3(), w).as_vec3();
    }
    out
}

/// Places canonical joints in the table frame: `position + rotate(orientation, canonical[i])`.
///
/// The input is single precision, so the result can differ in the last bit from
/// [`SynthHand::pose_joints`], which starts from the double-precision vector.
#[must_use]
pub fn place(canonical: &CanonicalPose, position: Vec3, orientation: Quat) -> PlacedJoints {
    place_f64(
        &canonical.map(|j| j.as_dvec3()),
        position.as_dvec3(),
        orientation.as_dquat().normalize(),
    )
}

/// Unit vector pointing out of the palm (`palm_normal_rule` of the vector).
///
/// `u = index_proximal - wrist`, `v = little_proximal - wrist`; right hand `normalize(u x v)`,
/// left hand `normalize(v x u)`. `None` if the three joints are collinear.
#[must_use]
pub fn palm_normal(joints: &[Vec3; JOINT_COUNT], handedness: Handedness) -> Option<Vec3> {
    let wrist = joints[HandJoint::Wrist.index()];
    let u = joints[HandJoint::IndexProximal.index()] - wrist;
    let v = joints[HandJoint::LittleProximal.index()] - wrist;
    match handedness {
        Handedness::Right => u.cross(v),
        Handedness::Left => v.cross(u),
    }
    .try_normalize()
}

/// Distance between the thumb tip and the index tip, metres.
#[must_use]
pub fn pinch_aperture(joints: &[Vec3; JOINT_COUNT]) -> f32 {
    joints[HandJoint::ThumbTip.index()].distance(joints[HandJoint::IndexTip.index()])
}

/// Distance from a fingertip to the palm joint, metres.
#[must_use]
pub fn tip_to_palm(joints: &[Vec3; JOINT_COUNT], finger: Finger) -> f32 {
    joints[finger.tip().index()].distance(joints[HandJoint::Palm.index()])
}

/// Straight distance from the knuckle (proximal joint) to the tip divided by the summed bone
/// lengths between them; 1 = fully straight. Returns 0 for a degenerate finger.
#[must_use]
pub fn extension_ratio(joints: &[Vec3; JOINT_COUNT], finger: Finger) -> f32 {
    // `Finger::joints` starts at the metacarpal joint; the knuckle is the next one.
    let chain = &finger.joints()[1..];
    let path: f32 = chain
        .windows(2)
        .map(|pair| joints[pair[0].index()].distance(joints[pair[1].index()]))
        .sum();
    if path <= f32::MIN_POSITIVE {
        return 0.0;
    }
    let first = joints[chain[0].index()];
    let last = joints[chain[chain.len() - 1].index()];
    first.distance(last) / path
}

/// Length of each segment of [`BONES`], in the same order.
#[must_use]
pub fn bone_lengths(joints: &[Vec3; JOINT_COUNT]) -> [f32; 25] {
    BONES.map(|(a, b)| joints[a.index()].distance(joints[b.index()]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{Rng, SeedableRng};
    use rand_chacha::ChaCha8Rng;
    use std::f32::consts::FRAC_PI_2;

    fn hand() -> &'static SynthHand {
        SynthHand::embedded()
    }

    fn random_quat(rng: &mut ChaCha8Rng) -> Quat {
        loop {
            let q = Quat::from_xyzw(
                rng.gen_range(-1.0..1.0),
                rng.gen_range(-1.0..1.0),
                rng.gen_range(-1.0..1.0),
                rng.gen_range(-1.0..1.0),
            );
            if q.length() > 0.1 {
                return q.normalize();
            }
        }
    }

    #[test]
    fn embedded_vector_loads() {
        let from_text = SynthHand::from_json(HAND_POSES_JSON).unwrap();
        assert_eq!(&from_text, hand());
        for &kind in PoseKind::ALL {
            let pose = hand().canonical(kind, Handedness::Right);
            assert_eq!(pose[HandJoint::Palm.index()], Vec3::ZERO);
            // Fingers start behind the palm joint (+Z is towards the wrist).
            assert!(pose[HandJoint::Wrist.index()].z > 0.0);
        }
    }

    #[test]
    fn bones_form_a_tree_over_all_joints() {
        let mut reached = vec![HandJoint::Palm];
        for (parent, child) in BONES {
            assert!(
                reached.contains(&parent),
                "{parent:?} used before being reached"
            );
            assert!(!reached.contains(&child), "{child:?} reached twice");
            reached.push(child);
        }
        reached.sort();
        assert_eq!(reached, HandJoint::ALL.to_vec());
    }

    /// The vector rounds coordinates to 1e-6 m, so a length computed from it can be off by at
    /// most sqrt(3) * 1e-6 m (both ends off by half a unit on each axis); two poses can then
    /// differ by twice that.
    const BONE_TOLERANCE_M: f32 = 3.5e-6;

    #[test]
    fn bone_lengths_do_not_depend_on_the_pose() {
        let reference = bone_lengths(&hand().canonical(PoseKind::Flat, Handedness::Right));
        for len in reference {
            assert!(len > 0.015 && len < 0.07, "implausible bone length {len}");
        }
        for &kind in PoseKind::ALL {
            for &handedness in Handedness::ALL {
                let lengths = bone_lengths(&hand().canonical(kind, handedness));
                for (i, (a, b)) in lengths.iter().zip(&reference).enumerate() {
                    assert!(
                        (a - b).abs() <= BONE_TOLERANCE_M,
                        "bone {:?} is {a} in {kind} ({handedness}) and {b} in flat",
                        BONES[i]
                    );
                }
            }
        }
    }

    #[test]
    fn pinch_closes_thumb_and_index() {
        let open = pinch_aperture(&hand().canonical(PoseKind::Open, Handedness::Right));
        let pinch = pinch_aperture(&hand().canonical(PoseKind::Pinch, Handedness::Right));
        assert!(pinch < open);
        assert!(pinch < 0.01, "pinch aperture {pinch}");
        assert!(open > 0.08, "open aperture {open}");
        // The other poses keep the tips clearly apart.
        for kind in [PoseKind::Fist, PoseKind::Point, PoseKind::Flat] {
            assert!(pinch_aperture(&hand().canonical(kind, Handedness::Right)) > 5.0 * pinch);
        }
    }

    #[test]
    fn poses_have_the_expected_finger_extension() {
        let ratio =
            |kind, finger| extension_ratio(&hand().canonical(kind, Handedness::Right), finger);
        for finger in Finger::ALL {
            assert!(ratio(PoseKind::Flat, finger) > 0.99);
            assert!(ratio(PoseKind::Open, finger) > 0.99);
        }
        for finger in [Finger::Index, Finger::Middle, Finger::Ring, Finger::Little] {
            assert!(ratio(PoseKind::Fist, finger) < 0.5);
        }
        assert!(ratio(PoseKind::Point, Finger::Index) > 0.99);
        for finger in [Finger::Middle, Finger::Ring, Finger::Little] {
            assert!(ratio(PoseKind::Point, finger) < 0.5);
        }
    }

    #[test]
    fn left_hand_is_the_mirror_image() {
        for &kind in PoseKind::ALL {
            let right = hand().canonical(kind, Handedness::Right);
            let left = hand().canonical(kind, Handedness::Left);
            assert_eq!(left, mirror(&right));
            assert_eq!(mirror(&left), right);
            for (l, r) in left.iter().zip(&right) {
                assert_eq!((l.x, l.y, l.z), (-r.x, r.y, r.z));
            }
            // The thumb is on -X for the right hand and on +X for the left hand.
            assert!(right[HandJoint::ThumbTip.index()].x < right[HandJoint::LittleTip.index()].x);
            assert!(left[HandJoint::ThumbTip.index()].x > left[HandJoint::LittleTip.index()].x);
            // Mirroring keeps every distance.
            assert_eq!(bone_lengths(&left), bone_lengths(&right));
            // The palm normal rule compensates the mirror: both palms face -Y.
            let nr = palm_normal(&right, Handedness::Right).unwrap();
            let nl = palm_normal(&left, Handedness::Left).unwrap();
            assert!(nr.y < -0.99 && nl.y < -0.99);
            assert!((nl - Vec3::new(-nr.x, nr.y, nr.z)).length() < 1e-6);
            // Applying the right-hand rule to a left hand gives the back of the hand.
            let wrong = palm_normal(&left, Handedness::Right).unwrap();
            assert!((wrong + nl).length() < 1e-6);
        }
    }

    #[test]
    fn placement_is_mirror_then_rotate_then_translate() {
        let position = Vec3::new(0.1, 0.2, -0.05);
        // +90 degrees about Y sends -Z (finger direction) to -X.
        let orientation = Quat::from_rotation_y(FRAC_PI_2);
        let right = hand().canonical(PoseKind::Flat, Handedness::Right);
        let placed_left =
            hand().pose_joints(PoseKind::Flat, Handedness::Left, position, orientation);
        for (i, r) in right.iter().enumerate() {
            let mirrored = Vec3::new(-r.x, r.y, r.z);
            let expected = position + orientation * mirrored;
            assert!((placed_left[i] - expected).length() < 1e-6);
        }
        // Mirroring after rotating would give a different hand.
        let tip = HandJoint::MiddleTip.index();
        let wrong = {
            let p = position + orientation * right[tip];
            Vec3::new(-p.x, p.y, p.z)
        };
        assert!((placed_left[tip] - wrong).length() > 0.05);
        // Fingers of the rotated hand point to -X.
        let finger_dir = (placed_left[tip] - placed_left[HandJoint::Palm.index()]).normalize();
        assert!(finger_dir.x < -0.99, "{finger_dir}");
        // Identity orientation: canonical axes coincide with the table axes.
        let plain = hand().pose_joints(PoseKind::Flat, Handedness::Right, position, Quat::IDENTITY);
        for (p, c) in plain.iter().zip(&right) {
            assert!((*p - (position + *c)).length() < 1e-7);
        }
        // `place` starts from single-precision canonical joints, so it can differ from
        // `pose_joints` in the last bit.
        for (a, b) in place(&right, position, Quat::IDENTITY).iter().zip(&plain) {
            assert!((*a - *b).length() < 1e-7);
        }
    }

    #[test]
    fn placement_is_rigid_for_random_orientations() {
        let mut rng = ChaCha8Rng::seed_from_u64(42);
        for _ in 0..100 {
            let kind = PoseKind::ALL[rng.gen_range(0..5)];
            let handedness = Handedness::ALL[rng.gen_range(0..2)];
            let position = Vec3::new(
                rng.gen_range(-0.5..0.5),
                rng.gen_range(0.0..0.5),
                rng.gen_range(-0.5..0.5),
            );
            let orientation = random_quat(&mut rng);
            let canonical = hand().canonical(kind, handedness);
            let placed = hand().pose_joints(kind, handedness, position, orientation);
            assert!((placed[0] - position).length() < 1e-7);
            for (a, b) in bone_lengths(&placed).iter().zip(&bone_lengths(&canonical)) {
                assert!((a - b).abs() < 1e-6);
            }
            assert!(
                (pinch_aperture(&placed) - pinch_aperture(&canonical)).abs() < 1e-6,
                "aperture changed under a rigid motion"
            );
            // The palm normal rotates with the hand.
            let n_canonical = palm_normal(&canonical, handedness).unwrap();
            let n_placed = palm_normal(&placed, handedness).unwrap();
            assert!((n_placed - orientation * n_canonical).length() < 1e-4);
            let hand_dto = hand().pose(kind, handedness, position, orientation);
            assert_eq!(hand_dto.handedness, handedness);
            assert_eq!(hand_dto.confidence, 1.0);
            assert_eq!(hand_dto.joints_vec3(), placed);
        }
    }

    #[test]
    fn interpolation_hits_both_ends_and_blends_in_between() {
        let a = PosePlacement {
            kind: PoseKind::Open,
            position: Vec3::new(0.0, 0.2, 0.1),
            orientation: Quat::IDENTITY,
        };
        let b = PosePlacement {
            kind: PoseKind::Pinch,
            position: Vec3::new(0.1, 0.25, 0.0),
            orientation: Quat::from_rotation_y(FRAC_PI_2),
        };
        for &handedness in Handedness::ALL {
            let at_a = hand().pose_joints(a.kind, handedness, a.position, a.orientation);
            let at_b = hand().pose_joints(b.kind, handedness, b.position, b.orientation);
            assert_eq!(hand().interpolate(handedness, &a, &b, 0.0), at_a);
            assert_eq!(hand().interpolate(handedness, &a, &b, 1.0), at_b);
            // Out-of-range weights are clamped.
            assert_eq!(hand().interpolate(handedness, &a, &b, -3.0), at_a);
            assert_eq!(hand().interpolate(handedness, &a, &b, 7.0), at_b);
            let mid = hand().interpolate(handedness, &a, &b, 0.5);
            // Palm joint is the canonical origin, so it follows the position blend exactly.
            assert!((mid[0] - Vec3::new(0.05, 0.225, 0.05)).length() < 1e-6);
            // Half-way pose: canonical blend rotated by half the rotation.
            let canonical = blend(
                &hand().canonical(a.kind, handedness),
                &hand().canonical(b.kind, handedness),
                0.5,
            );
            let expected = place(&canonical, mid[0], Quat::from_rotation_y(FRAC_PI_2 / 2.0));
            for (m, e) in mid.iter().zip(&expected) {
                assert!((*m - *e).length() < 1e-6);
            }
            let aperture = pinch_aperture(&mid);
            assert!(aperture < pinch_aperture(&at_a) && aperture > pinch_aperture(&at_b));
        }
    }

    #[test]
    fn blend_ends_are_exact() {
        let a = hand().canonical(PoseKind::Fist, Handedness::Right);
        let b = hand().canonical(PoseKind::Flat, Handedness::Right);
        assert_eq!(blend(&a, &b, 0.0), a);
        assert_eq!(blend(&a, &b, 1.0), b);
        let mid = blend(&a, &b, 0.5);
        for ((m, x), y) in mid.iter().zip(&a).zip(&b) {
            assert!((*m - (*x + *y) * 0.5).length() < 1e-7);
        }
    }

    #[test]
    fn degenerate_inputs_do_not_divide_by_zero() {
        let flat = [Vec3::ZERO; JOINT_COUNT];
        assert_eq!(palm_normal(&flat, Handedness::Right), None);
        assert_eq!(extension_ratio(&flat, Finger::Index), 0.0);
        assert_eq!(pinch_aperture(&flat), 0.0);
        assert_eq!(tip_to_palm(&flat, Finger::Thumb), 0.0);
    }

    #[test]
    fn broken_documents_are_rejected_with_a_reason() {
        let mut doc: serde_json::Value = serde_json::from_str(HAND_POSES_JSON).unwrap();
        doc["units"] = "mm".into();
        let err = SynthHand::from_json(&doc.to_string()).unwrap_err();
        assert!(
            matches!(err, SynthHandError::Content(ref m) if m.contains("units")),
            "{err}"
        );

        let mut doc: serde_json::Value = serde_json::from_str(HAND_POSES_JSON).unwrap();
        doc["joint_names"].as_array_mut().unwrap().swap(0, 1);
        assert!(matches!(
            SynthHand::from_json(&doc.to_string()),
            Err(SynthHandError::Content(_))
        ));

        let mut doc: serde_json::Value = serde_json::from_str(HAND_POSES_JSON).unwrap();
        doc["right"].as_object_mut().unwrap().remove("fist");
        let err = SynthHand::from_json(&doc.to_string()).unwrap_err();
        assert!(
            matches!(err, SynthHandError::Content(ref m) if m.contains("fist")),
            "{err}"
        );

        let mut doc: serde_json::Value = serde_json::from_str(HAND_POSES_JSON).unwrap();
        doc["right"]["open"]["joints"].as_array_mut().unwrap().pop();
        assert!(matches!(
            SynthHand::from_json(&doc.to_string()),
            Err(SynthHandError::Content(_))
        ));

        let mut doc: serde_json::Value = serde_json::from_str(HAND_POSES_JSON).unwrap();
        doc["right"]["open"]["joints"][0] = serde_json::json!([0.0, 0.01, 0.0]);
        let err = SynthHand::from_json(&doc.to_string()).unwrap_err();
        assert!(
            matches!(err, SynthHandError::Content(ref m) if m.contains("origin")),
            "{err}"
        );

        let mut doc: serde_json::Value = serde_json::from_str(HAND_POSES_JSON).unwrap();
        doc["right"]["open"]["joints"][7] = serde_json::json!([62.0, 0.0, 0.0]);
        assert!(matches!(
            SynthHand::from_json(&doc.to_string()),
            Err(SynthHandError::Content(_))
        ));

        assert!(matches!(
            SynthHand::from_json("{"),
            Err(SynthHandError::Json(_))
        ));
        assert!(matches!(
            SynthHand::from_json("{}"),
            Err(SynthHandError::Json(_))
        ));
    }
}
