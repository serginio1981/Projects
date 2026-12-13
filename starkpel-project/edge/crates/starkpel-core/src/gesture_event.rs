//! Gesture events (`gesture-event.schema.json`).
//!
//! In JSON the event carries `gesture` and a `params` object whose shape depends on it. Here
//! the pair is one value, [`GestureParams`], so a pinch cannot carry the parameters of a grab.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

use crate::common::{Quaternion, Vec3};
use crate::error::{check, ContractError, Validate};
use crate::serde_util::{narrow, optional};

str_enum! {
    /// The recognised gestures.
    pub enum GestureKind {
        Pinch => "pinch",
        Grab => "grab",
        OpenPalm => "open_palm",
        Point => "point",
        FlatHand => "flat_hand",
        TwoHandPinch => "two_hand_pinch",
    }
}

str_enum! {
    /// Phase of a gesture: every gesture is a `start`, zero or more `update` and one `end`.
    pub enum GesturePhase {
        Start => "start",
        Update => "update",
        End => "end",
    }
}

str_enum! {
    /// Which hand performs the gesture; `both` exactly for the two-hand pinch.
    pub enum GestureHand {
        Left => "left",
        Right => "right",
        Both => "both",
    }
}

str_enum! {
    /// Why a gesture ended.
    pub enum GestureEndReason {
        Released => "released",
        TrackingLost => "tracking_lost",
        Superseded => "superseded",
        Cancelled => "cancelled",
    }
}

/// Parameters of `pinch`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinchParams {
    /// Distance between thumb tip and index tip, metres.
    pub aperture_m: f64,
    /// 0 = at the release threshold, 1 = fully closed.
    pub strength: f64,
}

/// Parameters of `grab`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrabParams {
    /// 0 = at the release threshold, 1 = fully closed.
    pub strength: f64,
}

/// Parameters of `open_palm`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenPalmParams {
    /// Unit vector out of the palm, table frame.
    #[serde(deserialize_with = "narrow::vec3")]
    pub normal: Vec3,
}

/// Parameters of `point`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PointParams {
    /// Unit direction of the index finger, table frame.
    #[serde(deserialize_with = "narrow::vec3")]
    pub direction: Vec3,
}

/// Parameters of `flat_hand`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlatHandParams {
    /// Unit vector out of the palm, table frame.
    #[serde(deserialize_with = "narrow::vec3")]
    pub normal: Vec3,
    /// Unit direction of the fingers, table frame.
    #[serde(deserialize_with = "narrow::vec3")]
    pub direction: Vec3,
}

/// Parameters of `two_hand_pinch`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TwoHandPinchParams {
    /// Pinch point of the left hand, table frame.
    #[serde(deserialize_with = "narrow::vec3")]
    pub left: Vec3,
    /// Pinch point of the right hand, table frame.
    #[serde(deserialize_with = "narrow::vec3")]
    pub right: Vec3,
    /// Distance between the two pinch points, metres.
    pub separation_m: f64,
    /// Scale factor accumulated since the start of the gesture.
    pub scale: f64,
    /// Rotation accumulated since the start of the gesture.
    #[serde(deserialize_with = "narrow::quaternion")]
    pub rotation: Quaternion,
    /// Translation accumulated since the start of the gesture, metres.
    #[serde(deserialize_with = "narrow::vec3")]
    pub translation: Vec3,
}

/// A gesture together with its parameters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(untagged)]
pub enum GestureParams {
    /// Thumb and index tips together.
    Pinch(PinchParams),
    /// Closed fist.
    Grab(GrabParams),
    /// Open hand, fingers spread.
    OpenPalm(OpenPalmParams),
    /// Index extended, the rest closed.
    Point(PointParams),
    /// Flat hand, fingers together.
    FlatHand(FlatHandParams),
    /// Both hands pinching.
    TwoHandPinch(TwoHandPinchParams),
}

impl GestureParams {
    /// The gesture these parameters belong to.
    #[must_use]
    pub const fn kind(&self) -> GestureKind {
        match self {
            GestureParams::Pinch(_) => GestureKind::Pinch,
            GestureParams::Grab(_) => GestureKind::Grab,
            GestureParams::OpenPalm(_) => GestureKind::OpenPalm,
            GestureParams::Point(_) => GestureKind::Point,
            GestureParams::FlatHand(_) => GestureKind::FlatHand,
            GestureParams::TwoHandPinch(_) => GestureKind::TwoHandPinch,
        }
    }
}

impl Validate for GestureParams {
    fn validate(&self) -> Result<(), ContractError> {
        match self {
            GestureParams::Pinch(p) => {
                check::num_range("aperture_m", p.aperture_m, 0.0, 1.0)?;
                check::unit("strength", p.strength)
            }
            GestureParams::Grab(p) => check::unit("strength", p.strength),
            GestureParams::OpenPalm(p) => check::vec3("normal", &p.normal),
            GestureParams::Point(p) => check::vec3("direction", &p.direction),
            GestureParams::FlatHand(p) => {
                check::vec3("normal", &p.normal)?;
                check::vec3("direction", &p.direction)
            }
            GestureParams::TwoHandPinch(p) => {
                check::vec3("left", &p.left)?;
                check::vec3("right", &p.right)?;
                check::num_range("separation_m", p.separation_m, 0.0, 10.0)?;
                check::num_range_excl_min("scale", p.scale, 0.0, 1000.0)?;
                check::quat("rotation", &p.rotation)?;
                check::vec3("translation", &p.translation)
            }
        }
    }
}

/// A gesture event (`gesture-event.schema.json`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GestureEvent {
    /// Identifier shared by every phase of one gesture; starts at 1.
    pub gesture_id: u64,
    /// Phase of the gesture.
    pub phase: GesturePhase,
    /// Hand that performs it; `both` exactly for the two-hand pinch.
    pub hand: GestureHand,
    /// Tick at which the event was produced.
    pub tick: u64,
    /// Hand frame it was derived from.
    pub frame_id: u64,
    /// Capture time of that frame, nanoseconds.
    pub t_capture_ns: u64,
    /// Confidence in [0, 1].
    pub confidence: f64,
    /// Whether the gesture acts on the scene (clutch held, supervisor allows it).
    pub acting: bool,
    /// Reference point of the gesture, metres, table frame.
    pub position: Vec3,
    /// The gesture and its parameters (`gesture` + `params` in JSON).
    pub params: GestureParams,
    /// Why it ended; present exactly when `phase` is `end`.
    pub end_reason: Option<GestureEndReason>,
}

impl GestureEvent {
    /// The gesture (`gesture` in JSON).
    #[must_use]
    pub const fn gesture(&self) -> GestureKind {
        self.params.kind()
    }
}

impl Validate for GestureEvent {
    fn validate(&self) -> Result<(), ContractError> {
        check::int_range("gesture_id", self.gesture_id, 1, crate::MAX_SAFE_INTEGER)?;
        check::u53("tick", self.tick)?;
        check::u53("frame_id", self.frame_id)?;
        check::u53("t_capture_ns", self.t_capture_ns)?;
        check::unit("confidence", self.confidence)?;
        check::vec3("position", &self.position)?;
        check::nested("params", &self.params)?;
        let two_hands = self.gesture() == GestureKind::TwoHandPinch;
        check::ensure(
            (self.hand == GestureHand::Both) == two_hands,
            "hand",
            "must be `both` exactly for two_hand_pinch",
        )?;
        check::ensure(
            (self.phase == GesturePhase::End) == self.end_reason.is_some(),
            "end_reason",
            "must be present exactly when phase is `end`",
        )
    }
}

#[derive(Serialize)]
struct EventOut<'a> {
    gesture_id: u64,
    gesture: GestureKind,
    phase: GesturePhase,
    hand: GestureHand,
    tick: u64,
    frame_id: u64,
    t_capture_ns: u64,
    confidence: f64,
    acting: bool,
    position: Vec3,
    params: &'a GestureParams,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_reason: Option<GestureEndReason>,
}

impl Serialize for GestureEvent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        EventOut {
            gesture_id: self.gesture_id,
            gesture: self.gesture(),
            phase: self.phase,
            hand: self.hand,
            tick: self.tick,
            frame_id: self.frame_id,
            t_capture_ns: self.t_capture_ns,
            confidence: self.confidence,
            acting: self.acting,
            position: self.position,
            params: &self.params,
            end_reason: self.end_reason,
        }
        .serialize(serializer)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventIn {
    gesture_id: u64,
    gesture: GestureKind,
    phase: GesturePhase,
    hand: GestureHand,
    tick: u64,
    frame_id: u64,
    t_capture_ns: u64,
    confidence: f64,
    acting: bool,
    #[serde(deserialize_with = "narrow::vec3")]
    position: Vec3,
    params: serde_json::Value,
    #[serde(default, deserialize_with = "optional")]
    end_reason: Option<GestureEndReason>,
}

impl<'de> Deserialize<'de> for GestureEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = EventIn::deserialize(deserializer)?;
        let p = wire.params;
        let params = match wire.gesture {
            GestureKind::Pinch => serde_json::from_value(p).map(GestureParams::Pinch),
            GestureKind::Grab => serde_json::from_value(p).map(GestureParams::Grab),
            GestureKind::OpenPalm => serde_json::from_value(p).map(GestureParams::OpenPalm),
            GestureKind::Point => serde_json::from_value(p).map(GestureParams::Point),
            GestureKind::FlatHand => serde_json::from_value(p).map(GestureParams::FlatHand),
            GestureKind::TwoHandPinch => serde_json::from_value(p).map(GestureParams::TwoHandPinch),
        }
        .map_err(|e| D::Error::custom(format_args!("params of `{}`: {e}", wire.gesture)))?;
        Ok(GestureEvent {
            gesture_id: wire.gesture_id,
            phase: wire.phase,
            hand: wire.hand,
            tick: wire.tick,
            frame_id: wire.frame_id,
            t_capture_ns: wire.t_capture_ns,
            confidence: wire.confidence,
            acting: wire.acting,
            position: wire.position,
            params,
            end_reason: wire.end_reason,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pinch_start() -> GestureEvent {
        GestureEvent {
            gesture_id: 3,
            phase: GesturePhase::Start,
            hand: GestureHand::Right,
            tick: 120,
            frame_id: 60,
            t_capture_ns: 1_000_000,
            confidence: 0.9,
            acting: true,
            position: [0.0, 0.2, 0.1],
            params: GestureParams::Pinch(PinchParams {
                aperture_m: 0.01,
                strength: 0.8,
            }),
            end_reason: None,
        }
    }

    #[test]
    fn json_shape_has_gesture_next_to_params() {
        let event = pinch_start();
        // Through text: `to_value` would widen the single-precision position to f64 digits.
        let value: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&event).unwrap()).unwrap();
        assert_eq!(
            value,
            json!({
                "gesture_id": 3, "gesture": "pinch", "phase": "start", "hand": "right",
                "tick": 120, "frame_id": 60, "t_capture_ns": 1_000_000, "confidence": 0.9,
                "acting": true, "position": [0.0, 0.2, 0.1],
                "params": {"aperture_m": 0.01, "strength": 0.8}
            })
        );
        assert_eq!(
            serde_json::from_value::<GestureEvent>(value).unwrap(),
            event
        );
        assert!(event.validate().is_ok());
    }

    #[test]
    fn params_must_match_the_gesture() {
        let mut value = serde_json::to_value(pinch_start()).unwrap();
        value["gesture"] = json!("grab");
        let err = serde_json::from_value::<GestureEvent>(value).unwrap_err();
        assert!(err.to_string().contains("params of `grab`"), "{err}");

        let mut value = serde_json::to_value(pinch_start()).unwrap();
        value["params"]["extra"] = json!(1);
        assert!(serde_json::from_value::<GestureEvent>(value).is_err());

        let mut value = serde_json::to_value(pinch_start()).unwrap();
        value["params"] = json!([]);
        assert!(serde_json::from_value::<GestureEvent>(value).is_err());

        let mut value = serde_json::to_value(pinch_start()).unwrap();
        value["gesture"] = json!("wave");
        assert!(serde_json::from_value::<GestureEvent>(value).is_err());
    }

    #[test]
    fn end_reason_goes_with_the_end_phase() {
        let mut event = pinch_start();
        event.phase = GesturePhase::End;
        assert_eq!(event.validate().unwrap_err().path, "end_reason");
        event.end_reason = Some(GestureEndReason::Released);
        assert!(event.validate().is_ok());
        let value = serde_json::to_value(event).unwrap();
        assert_eq!(value["end_reason"], json!("released"));
        assert_eq!(
            serde_json::from_value::<GestureEvent>(value).unwrap(),
            event
        );

        event.phase = GesturePhase::Update;
        assert_eq!(event.validate().unwrap_err().path, "end_reason");

        // `null` is not an absent reason.
        let mut value = serde_json::to_value(pinch_start()).unwrap();
        value["end_reason"] = serde_json::Value::Null;
        assert!(serde_json::from_value::<GestureEvent>(value).is_err());
    }

    #[test]
    fn hand_both_only_for_two_hand_pinch() {
        let mut event = pinch_start();
        event.hand = GestureHand::Both;
        assert_eq!(event.validate().unwrap_err().path, "hand");

        let two = GestureEvent {
            hand: GestureHand::Both,
            params: GestureParams::TwoHandPinch(TwoHandPinchParams {
                left: [-0.1, 0.2, 0.0],
                right: [0.1, 0.2, 0.0],
                separation_m: 0.2,
                scale: 1.1,
                rotation: [0.0, 0.0, 0.0, 1.0],
                translation: [0.0, 0.0, 0.0],
            }),
            ..pinch_start()
        };
        assert!(two.validate().is_ok());
        assert_eq!(two.gesture(), GestureKind::TwoHandPinch);
        let one_hand = GestureEvent {
            hand: GestureHand::Left,
            ..two
        };
        assert_eq!(one_hand.validate().unwrap_err().path, "hand");
        let zero_scale = GestureEvent {
            params: GestureParams::TwoHandPinch(TwoHandPinchParams {
                left: [-0.1, 0.2, 0.0],
                right: [0.1, 0.2, 0.0],
                separation_m: 0.2,
                scale: 0.0,
                rotation: [0.0, 0.0, 0.0, 1.0],
                translation: [0.0, 0.0, 0.0],
            }),
            ..two
        };
        assert_eq!(zero_scale.validate().unwrap_err().path, "params.scale");
    }

    #[test]
    fn ranges() {
        let mut event = pinch_start();
        event.gesture_id = 0;
        assert_eq!(event.validate().unwrap_err().path, "gesture_id");
        let mut event = pinch_start();
        event.confidence = 1.01;
        assert_eq!(event.validate().unwrap_err().path, "confidence");
        let mut event = pinch_start();
        event.params = GestureParams::Pinch(PinchParams {
            aperture_m: 0.01,
            strength: -0.1,
        });
        assert_eq!(event.validate().unwrap_err().path, "params.strength");
        let mut event = pinch_start();
        event.position = [f32::NAN, 0.0, 0.0];
        assert_eq!(event.validate().unwrap_err().path, "position");
    }
}
