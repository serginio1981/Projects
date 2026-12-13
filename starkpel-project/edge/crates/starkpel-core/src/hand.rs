//! Hand frames (`hand-frame.schema.json`, `specs/coordinate-frames.md`, section 8).
//!
//! A hand is 26 joint positions in metres in the table frame (right-handed, origin at the
//! centre of the table surface, +Y up, +Z towards the main operator), in the joint order of
//! the OpenXR hand-tracking extension, used here as a neutral nomenclature.

use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::error::{check, ContractError, Validate};
use crate::ids::Slug;
use crate::serde_util::narrow;

/// Number of joints of a hand.
pub const JOINT_COUNT: usize = 26;

/// The 26 joints, in contract order. The discriminant is the index in `joints`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum HandJoint {
    Palm = 0,
    Wrist = 1,
    ThumbMetacarpal = 2,
    ThumbProximal = 3,
    ThumbDistal = 4,
    ThumbTip = 5,
    IndexMetacarpal = 6,
    IndexProximal = 7,
    IndexIntermediate = 8,
    IndexDistal = 9,
    IndexTip = 10,
    MiddleMetacarpal = 11,
    MiddleProximal = 12,
    MiddleIntermediate = 13,
    MiddleDistal = 14,
    MiddleTip = 15,
    RingMetacarpal = 16,
    RingProximal = 17,
    RingIntermediate = 18,
    RingDistal = 19,
    RingTip = 20,
    LittleMetacarpal = 21,
    LittleProximal = 22,
    LittleIntermediate = 23,
    LittleDistal = 24,
    LittleTip = 25,
}

impl HandJoint {
    /// Every joint, in contract order.
    pub const ALL: [HandJoint; JOINT_COUNT] = [
        HandJoint::Palm,
        HandJoint::Wrist,
        HandJoint::ThumbMetacarpal,
        HandJoint::ThumbProximal,
        HandJoint::ThumbDistal,
        HandJoint::ThumbTip,
        HandJoint::IndexMetacarpal,
        HandJoint::IndexProximal,
        HandJoint::IndexIntermediate,
        HandJoint::IndexDistal,
        HandJoint::IndexTip,
        HandJoint::MiddleMetacarpal,
        HandJoint::MiddleProximal,
        HandJoint::MiddleIntermediate,
        HandJoint::MiddleDistal,
        HandJoint::MiddleTip,
        HandJoint::RingMetacarpal,
        HandJoint::RingProximal,
        HandJoint::RingIntermediate,
        HandJoint::RingDistal,
        HandJoint::RingTip,
        HandJoint::LittleMetacarpal,
        HandJoint::LittleProximal,
        HandJoint::LittleIntermediate,
        HandJoint::LittleDistal,
        HandJoint::LittleTip,
    ];

    /// The five fingertips, thumb first.
    pub const TIPS: [HandJoint; 5] = [
        HandJoint::ThumbTip,
        HandJoint::IndexTip,
        HandJoint::MiddleTip,
        HandJoint::RingTip,
        HandJoint::LittleTip,
    ];

    /// Index of the joint in a `joints` array.
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The joint at `index`, if it is below 26.
    #[must_use]
    pub fn from_index(index: usize) -> Option<HandJoint> {
        Self::ALL.get(index).copied()
    }

    /// Contract name (`palm`, `wrist`, `thumb_metacarpal`, …, `little_tip`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            HandJoint::Palm => "palm",
            HandJoint::Wrist => "wrist",
            HandJoint::ThumbMetacarpal => "thumb_metacarpal",
            HandJoint::ThumbProximal => "thumb_proximal",
            HandJoint::ThumbDistal => "thumb_distal",
            HandJoint::ThumbTip => "thumb_tip",
            HandJoint::IndexMetacarpal => "index_metacarpal",
            HandJoint::IndexProximal => "index_proximal",
            HandJoint::IndexIntermediate => "index_intermediate",
            HandJoint::IndexDistal => "index_distal",
            HandJoint::IndexTip => "index_tip",
            HandJoint::MiddleMetacarpal => "middle_metacarpal",
            HandJoint::MiddleProximal => "middle_proximal",
            HandJoint::MiddleIntermediate => "middle_intermediate",
            HandJoint::MiddleDistal => "middle_distal",
            HandJoint::MiddleTip => "middle_tip",
            HandJoint::RingMetacarpal => "ring_metacarpal",
            HandJoint::RingProximal => "ring_proximal",
            HandJoint::RingIntermediate => "ring_intermediate",
            HandJoint::RingDistal => "ring_distal",
            HandJoint::RingTip => "ring_tip",
            HandJoint::LittleMetacarpal => "little_metacarpal",
            HandJoint::LittleProximal => "little_proximal",
            HandJoint::LittleIntermediate => "little_intermediate",
            HandJoint::LittleDistal => "little_distal",
            HandJoint::LittleTip => "little_tip",
        }
    }

    /// The joint with this contract name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<HandJoint> {
        Self::ALL.iter().copied().find(|j| j.name() == name)
    }
}

/// A finger. The thumb has four joints (no intermediate); the others have five.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Finger {
    Thumb,
    Index,
    Middle,
    Ring,
    Little,
}

impl Finger {
    /// Every finger, thumb first.
    pub const ALL: [Finger; 5] = [
        Finger::Thumb,
        Finger::Index,
        Finger::Middle,
        Finger::Ring,
        Finger::Little,
    ];

    /// The joints of the finger from the metacarpal to the tip.
    #[must_use]
    pub const fn joints(self) -> &'static [HandJoint] {
        use HandJoint as J;
        match self {
            Finger::Thumb => &[
                J::ThumbMetacarpal,
                J::ThumbProximal,
                J::ThumbDistal,
                J::ThumbTip,
            ],
            Finger::Index => &[
                J::IndexMetacarpal,
                J::IndexProximal,
                J::IndexIntermediate,
                J::IndexDistal,
                J::IndexTip,
            ],
            Finger::Middle => &[
                J::MiddleMetacarpal,
                J::MiddleProximal,
                J::MiddleIntermediate,
                J::MiddleDistal,
                J::MiddleTip,
            ],
            Finger::Ring => &[
                J::RingMetacarpal,
                J::RingProximal,
                J::RingIntermediate,
                J::RingDistal,
                J::RingTip,
            ],
            Finger::Little => &[
                J::LittleMetacarpal,
                J::LittleProximal,
                J::LittleIntermediate,
                J::LittleDistal,
                J::LittleTip,
            ],
        }
    }

    /// The fingertip.
    #[must_use]
    pub const fn tip(self) -> HandJoint {
        match self {
            Finger::Thumb => HandJoint::ThumbTip,
            Finger::Index => HandJoint::IndexTip,
            Finger::Middle => HandJoint::MiddleTip,
            Finger::Ring => HandJoint::RingTip,
            Finger::Little => HandJoint::LittleTip,
        }
    }
}

str_enum! {
    /// Anatomical hand of the operator (`common.handedness`).
    pub enum Handedness {
        Left => "left",
        Right => "right",
    }
}

impl Handedness {
    /// The other hand.
    #[must_use]
    pub const fn opposite(self) -> Handedness {
        match self {
            Handedness::Left => Handedness::Right,
            Handedness::Right => Handedness::Left,
        }
    }
}

/// Joint positions of one hand: `[x, y, z]` in metres for each of the 26 joints.
pub type JointPositions = [[f32; 3]; JOINT_COUNT];

/// One tracked hand (`hand-frame#/$defs/hand`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hand {
    /// Which hand.
    pub handedness: Handedness,
    /// Tracking confidence in [0, 1].
    #[serde(deserialize_with = "narrow::unit")]
    pub confidence: f32,
    /// The 26 joint positions, metres, table frame.
    #[serde(deserialize_with = "narrow::joints")]
    pub joints: JointPositions,
}

impl Hand {
    /// Builds a hand from `glam` vectors.
    #[must_use]
    pub fn from_vec3(
        handedness: Handedness,
        confidence: f32,
        joints: &[Vec3; JOINT_COUNT],
    ) -> Self {
        let mut out = [[0.0f32; 3]; JOINT_COUNT];
        for (dst, src) in out.iter_mut().zip(joints) {
            *dst = src.to_array();
        }
        Self {
            handedness,
            confidence,
            joints: out,
        }
    }

    /// Position of one joint.
    #[must_use]
    pub fn joint(&self, joint: HandJoint) -> Vec3 {
        Vec3::from_array(self.joints[joint.index()])
    }

    /// All joint positions as `glam` vectors.
    #[must_use]
    pub fn joints_vec3(&self) -> [Vec3; JOINT_COUNT] {
        self.joints.map(Vec3::from_array)
    }
}

impl Validate for Hand {
    fn validate(&self) -> Result<(), ContractError> {
        check::unit("confidence", f64::from(self.confidence))?;
        for (i, joint) in self.joints.iter().enumerate() {
            check::vec3(&format!("joints[{i}]"), joint)?;
        }
        Ok(())
    }
}

/// Checks the rule shared by `hand-frame.hands` and `scene_state.hands`: at most two hands and
/// at most one per handedness, each valid.
pub(crate) fn validate_hands(path: &str, hands: &[Hand]) -> Result<(), ContractError> {
    check::max_items(path, hands.len(), 2)?;
    if hands.len() == 2 && hands[0].handedness == hands[1].handedness {
        return check::fail(path, "at most one hand per handedness");
    }
    check::each(path, hands)
}

/// A frame of hand tracking (`hand-frame.schema.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandFrame {
    /// Strictly increasing within a source.
    pub frame_id: u64,
    /// Capture time, nanoseconds of the runtime monotonic clock (of the client clock in
    /// WebSocket client messages).
    pub t_capture_ns: u64,
    /// Which adapter produced the frame (`sim.script`, `sim.ws`, a sensor adapter name…).
    pub source: Slug,
    /// Zero, one or two hands; at most one per handedness.
    pub hands: Vec<Hand>,
}

impl HandFrame {
    /// The hand of the given handedness, if it is tracked in this frame.
    #[must_use]
    pub fn hand(&self, handedness: Handedness) -> Option<&Hand> {
        self.hands.iter().find(|h| h.handedness == handedness)
    }
}

impl Validate for HandFrame {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("frame_id", self.frame_id)?;
        check::u53("t_capture_ns", self.t_capture_ns)?;
        validate_hands("hands", &self.hands)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The joint order of section 8.1 of the project brief, written out independently.
    const BRIEF_ORDER: [&str; 26] = [
        "palm",
        "wrist",
        "thumb_metacarpal",
        "thumb_proximal",
        "thumb_distal",
        "thumb_tip",
        "index_metacarpal",
        "index_proximal",
        "index_intermediate",
        "index_distal",
        "index_tip",
        "middle_metacarpal",
        "middle_proximal",
        "middle_intermediate",
        "middle_distal",
        "middle_tip",
        "ring_metacarpal",
        "ring_proximal",
        "ring_intermediate",
        "ring_distal",
        "ring_tip",
        "little_metacarpal",
        "little_proximal",
        "little_intermediate",
        "little_distal",
        "little_tip",
    ];

    fn hand(handedness: Handedness) -> Hand {
        let mut joints = [[0.0f32; 3]; JOINT_COUNT];
        for (i, j) in joints.iter_mut().enumerate() {
            *j = [i as f32 * 0.01, 0.1, -0.2];
        }
        Hand {
            handedness,
            confidence: 0.9,
            joints,
        }
    }

    fn frame(hands: Vec<Hand>) -> HandFrame {
        HandFrame {
            frame_id: 7,
            t_capture_ns: 1_000,
            source: Slug::new("sim.script").unwrap(),
            hands,
        }
    }

    #[test]
    fn joint_order_matches_the_brief() {
        for (i, name) in BRIEF_ORDER.iter().enumerate() {
            let joint = HandJoint::from_index(i).unwrap();
            assert_eq!(joint.index(), i);
            assert_eq!(joint.name(), *name);
            assert_eq!(HandJoint::from_name(name), Some(joint));
            assert_eq!(HandJoint::ALL[i], joint);
        }
        assert_eq!(HandJoint::from_index(26), None);
        assert_eq!(HandJoint::from_name("thumb_intermediate"), None);
    }

    #[test]
    fn fingers_cover_every_joint_except_palm_and_wrist() {
        let mut seen = vec![HandJoint::Palm, HandJoint::Wrist];
        for finger in Finger::ALL {
            let joints = finger.joints();
            assert_eq!(joints.len(), if finger == Finger::Thumb { 4 } else { 5 });
            assert_eq!(*joints.last().unwrap(), finger.tip());
            // Consecutive indices from metacarpal to tip.
            for pair in joints.windows(2) {
                assert_eq!(pair[1].index(), pair[0].index() + 1);
            }
            seen.extend_from_slice(joints);
        }
        seen.sort();
        assert_eq!(seen, HandJoint::ALL.to_vec());
        assert_eq!(HandJoint::TIPS, Finger::ALL.map(Finger::tip));
    }

    #[test]
    fn frame_validation() {
        assert!(frame(vec![]).validate().is_ok());
        assert!(frame(vec![hand(Handedness::Right)]).validate().is_ok());
        assert!(frame(vec![hand(Handedness::Left), hand(Handedness::Right)])
            .validate()
            .is_ok());
        let two_right = frame(vec![hand(Handedness::Right), hand(Handedness::Right)]);
        assert_eq!(two_right.validate().unwrap_err().path, "hands");
        let three = frame(vec![
            hand(Handedness::Left),
            hand(Handedness::Right),
            hand(Handedness::Left),
        ]);
        assert!(three.validate().is_err());

        let mut bad = hand(Handedness::Left);
        bad.confidence = 1.5;
        assert_eq!(
            frame(vec![bad]).validate().unwrap_err().path,
            "hands[0].confidence"
        );
        let mut bad = hand(Handedness::Left);
        bad.joints[3][1] = f32::NAN;
        assert_eq!(
            frame(vec![bad]).validate().unwrap_err().path,
            "hands[0].joints[3]"
        );
        let mut bad = hand(Handedness::Left);
        bad.joints[25][0] = f32::INFINITY;
        assert!(frame(vec![bad]).validate().is_err());

        let mut late = frame(vec![]);
        late.t_capture_ns = 1 << 53;
        assert!(late.validate().is_err());
    }

    #[test]
    fn serde_shape() {
        let f = frame(vec![hand(Handedness::Right)]);
        let text = serde_json::to_string(&f).unwrap();
        assert!(text.starts_with(r#"{"frame_id":7,"t_capture_ns":1000,"source":"sim.script","hands":[{"handedness":"right","confidence":0.9,"joints":[[0.0,0.1,-0.2],[0.01,0.1,-0.2],"#));
        assert_eq!(serde_json::from_str::<HandFrame>(&text).unwrap(), f);
        // Wrong joint count, wrong coordinate count, unknown member.
        let mut value = serde_json::to_value(&f).unwrap();
        value["hands"][0]["joints"].as_array_mut().unwrap().pop();
        assert!(serde_json::from_value::<HandFrame>(value).is_err());
        let mut value = serde_json::to_value(&f).unwrap();
        value["hands"][0]["joints"][3].as_array_mut().unwrap().pop();
        assert!(serde_json::from_value::<HandFrame>(value).is_err());
        let mut value = serde_json::to_value(&f).unwrap();
        value["extra"] = serde_json::json!(1);
        assert!(serde_json::from_value::<HandFrame>(value).is_err());
        assert_eq!(
            f.hand(Handedness::Right).unwrap().joint(HandJoint::Wrist),
            Vec3::new(0.01, 0.1, -0.2)
        );
        assert!(f.hand(Handedness::Left).is_none());
        let h = hand(Handedness::Left);
        assert_eq!(Hand::from_vec3(Handedness::Left, 0.9, &h.joints_vec3()), h);
    }
}
