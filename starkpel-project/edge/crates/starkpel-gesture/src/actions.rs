//! High-level actions produced by the interaction engine.
//!
//! Actions are requests for the runtime, which owns the scene, the session and the commands:
//! the engine never applies anything itself. Continuous actions carry an `id` (from 1, separate
//! from the gesture ids) and go through `begin`, `update` and exactly one `end`.

use glam::Vec3;
use starkpel_core::common::{DestructiveTool, Tool, ToolArming};
use starkpel_core::hand::Handedness;
use starkpel_core::math::{Plane3, Segment3, Similarity};

/// How a continuous action ended for the scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionOutcome {
    /// Keep the effect (for a resection stroke: apply it now).
    Committed,
    /// Drop the effect that is still pending (a resection stroke is not applied; a retraction
    /// target returns to rest). Effects already applied tick by tick (navigation, the cut
    /// plane, incision quads) stay applied: undoing them is a runtime command.
    Discarded,
}

/// Why a continuous action ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ActionEndReason {
    /// The gesture that drove it ended normally.
    Released,
    /// The clutch was released.
    ClutchReleased,
    /// The runtime closed the gate (session not active, supervisor not in `active` or
    /// `degraded`).
    GateClosed,
    /// The stop was asserted.
    StopAsserted,
    /// The peripheral was disconnected.
    PeripheralLost,
    /// The hand that drove it was lost.
    TrackingLost,
    /// The operator raised an open palm (user halt).
    UserHalt,
    /// Another gesture took over (two-hand pinch over a grab, for example).
    Superseded,
    /// [`crate::InteractionEngine::cancel_all`] or a recognizer reset.
    Cancelled,
    /// The tool changed.
    ToolChanged,
    /// The destructive tool was disarmed.
    Disarmed,
    /// The runtime reported a risk alert pending acknowledgement.
    RiskPending,
}

impl ActionEndReason {
    /// Every reason.
    pub const ALL: [ActionEndReason; 12] = [
        ActionEndReason::Released,
        ActionEndReason::ClutchReleased,
        ActionEndReason::GateClosed,
        ActionEndReason::StopAsserted,
        ActionEndReason::PeripheralLost,
        ActionEndReason::TrackingLost,
        ActionEndReason::UserHalt,
        ActionEndReason::Superseded,
        ActionEndReason::Cancelled,
        ActionEndReason::ToolChanged,
        ActionEndReason::Disarmed,
        ActionEndReason::RiskPending,
    ];

    /// Lowercase name (for metric attributes).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            ActionEndReason::Released => "released",
            ActionEndReason::ClutchReleased => "clutch_released",
            ActionEndReason::GateClosed => "gate_closed",
            ActionEndReason::StopAsserted => "stop_asserted",
            ActionEndReason::PeripheralLost => "peripheral_lost",
            ActionEndReason::TrackingLost => "tracking_lost",
            ActionEndReason::UserHalt => "user_halt",
            ActionEndReason::Superseded => "superseded",
            ActionEndReason::Cancelled => "cancelled",
            ActionEndReason::ToolChanged => "tool_changed",
            ActionEndReason::Disarmed => "disarmed",
            ActionEndReason::RiskPending => "risk_pending",
        }
    }
}

/// Phase of a continuous action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionPhase {
    /// First message of the action.
    Begin,
    /// New value while the action continues.
    Update,
    /// Last message of the action.
    End {
        /// Why it ended.
        reason: ActionEndReason,
        /// What to do with its pending effect.
        outcome: ActionOutcome,
    },
}

impl ActionPhase {
    /// `true` for [`ActionPhase::End`].
    #[must_use]
    pub const fn is_end(self) -> bool {
        matches!(self, ActionPhase::End { .. })
    }
}

/// What drives a model manipulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManipulationSource {
    /// A one-hand grab: translation and rotation.
    Grab(Handedness),
    /// The two-hand pinch: uniform scale, rotation and translation.
    TwoHandPinch,
}

/// A capsule: the points within `radius_m` of the segment `a`-`b`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Capsule {
    /// First end of the axis, metres.
    pub a: Vec3,
    /// Second end of the axis, metres.
    pub b: Vec3,
    /// Radius, metres.
    pub radius_m: f32,
}

impl Capsule {
    /// The axis.
    #[must_use]
    pub fn axis(&self) -> Segment3 {
        Segment3::new(self.a, self.b)
    }

    /// `p` is inside the capsule (or on its boundary).
    #[must_use]
    pub fn contains(&self, p: Vec3) -> bool {
        self.axis().distance_to_point(p) <= self.radius_m
    }
}

/// The quadrilateral swept by a blade between two instants: corners `a0, b0, b1, a1` (the
/// blade was `a0`-`b0` before and is `a1`-`b1` now).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BladeQuad {
    /// Corners in order around the quadrilateral.
    pub corners: [Vec3; 4],
}

impl BladeQuad {
    /// Area of the (possibly non-planar) quadrilateral, as the sum of its two triangles
    /// `a0 b0 b1` and `a0 b1 a1`.
    #[must_use]
    pub fn area(&self) -> f32 {
        let [a0, b0, b1, a1] = self.corners;
        0.5 * (b0 - a0).cross(b1 - a0).length() + 0.5 * (b1 - a0).cross(a1 - a0).length()
    }
}

/// A high-level action for the runtime.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    /// `navigate`: moves, rotates and scales the model. `transform` is the change since
    /// `begin` in scene coordinates: model pose = `transform` after the pose at `begin`.
    ModelManipulation {
        /// Action id.
        id: u64,
        /// Phase.
        phase: ActionPhase,
        /// Gesture that drives it.
        source: ManipulationSource,
        /// Fixed point of rotation and scale at `begin` (palm or two-hand midpoint).
        pivot: Vec3,
        /// Change since `begin`.
        transform: Similarity,
    },
    /// `clip`: the cut plane follows the palm of a flat hand.
    ClipPlane {
        /// Action id.
        id: u64,
        /// Phase.
        phase: ActionPhase,
        /// Hand.
        hand: Handedness,
        /// Plane; the hidden side is the one its normal points away from.
        plane: Plane3,
    },
    /// `retract`: a grabbed tissue point follows the hand (scaled).
    TissueGrab {
        /// Action id.
        id: u64,
        /// Phase.
        phase: ActionPhase,
        /// Hand.
        hand: Handedness,
        /// Grabbed point at `begin` (snapped to the surface when close).
        anchor: Vec3,
        /// Current target: `anchor + motion_scale * hand displacement`.
        target: Vec3,
    },
    /// `resect`: a stroke that removes the tissue inside a capsule, applied only when it ends
    /// committed.
    ResectStroke {
        /// Action id.
        id: u64,
        /// Phase.
        phase: ActionPhase,
        /// Hand.
        hand: Handedness,
        /// Capsule between the start point and the current (scaled) tip position.
        capsule: Capsule,
    },
    /// `incise`: the ulnar edge of a flat hand is a blade; each update carries the quad swept
    /// since the previous one, applied tick by tick.
    BladeSweep {
        /// Action id.
        id: u64,
        /// Phase.
        phase: ActionPhase,
        /// Hand.
        hand: Handedness,
        /// Current (scaled) blade.
        blade: Segment3,
        /// Quad swept since the previous emitted blade (none on `begin` and `end`).
        swept: Option<BladeQuad>,
    },
    /// `measure`: place a measurement point.
    PlaceMeasurePoint {
        /// Hand.
        hand: Handedness,
        /// Point, metres.
        point: Vec3,
        /// The point was snapped to the surface.
        snapped: bool,
    },
    /// `annotate`: place an annotation marker.
    PlaceAnnotation {
        /// Hand.
        hand: Handedness,
        /// Position, metres.
        position: Vec3,
        /// The position was snapped to the surface.
        snapped: bool,
    },
    /// Short press of the auxiliary pedal: request `set_tool` (origin `pedal`) with `next`.
    NextTool {
        /// Tool when the press ended.
        current: Tool,
        /// Next enabled tool in the canonical order.
        next: Tool,
    },
    /// Long press of the auxiliary pedal: request `arm_tool` (origin `pedal`). The runtime
    /// evaluates it and calls [`crate::InteractionEngine::arm`] when accepted.
    ArmActiveTool {
        /// The active destructive tool.
        tool: DestructiveTool,
    },
    /// The arming state changed (arming accepted or a disarm detected or ordered).
    Arming(ToolArming),
    /// Open palm with the clutch pressed: user halt request (`user_request`).
    Halt {
        /// Hand.
        hand: Handedness,
    },
    /// Tracking loss relevant to the supervisor: a hand that was acting was lost (`Some`), or
    /// no hand is tracked while the clutch is pressed (`None`).
    TrackingLost {
        /// The lost hand, if the loss concerns one hand.
        hand: Option<Handedness>,
    },
    /// Every continuous action was ended (the individual ends are emitted too).
    CancelAll {
        /// Why.
        reason: ActionEndReason,
    },
}

impl Action {
    /// Id of a continuous action.
    #[must_use]
    pub fn id(&self) -> Option<u64> {
        match *self {
            Action::ModelManipulation { id, .. }
            | Action::ClipPlane { id, .. }
            | Action::TissueGrab { id, .. }
            | Action::ResectStroke { id, .. }
            | Action::BladeSweep { id, .. } => Some(id),
            _ => None,
        }
    }

    /// Phase of a continuous action.
    #[must_use]
    pub fn phase(&self) -> Option<ActionPhase> {
        match *self {
            Action::ModelManipulation { phase, .. }
            | Action::ClipPlane { phase, .. }
            | Action::TissueGrab { phase, .. }
            | Action::ResectStroke { phase, .. }
            | Action::BladeSweep { phase, .. } => Some(phase),
            _ => None,
        }
    }

    /// The action changes the scene (model pose, cut plane, tissue, measurements or
    /// annotations). Requests, arming changes, halts and tracking notices do not.
    #[must_use]
    pub fn modifies_scene(&self) -> bool {
        matches!(
            self,
            Action::ModelManipulation { .. }
                | Action::ClipPlane { .. }
                | Action::TissueGrab { .. }
                | Action::ResectStroke { .. }
                | Action::BladeSweep { .. }
                | Action::PlaceMeasurePoint { .. }
                | Action::PlaceAnnotation { .. }
        )
    }

    /// The action removes tissue (resection or incision).
    #[must_use]
    pub fn is_destructive(&self) -> bool {
        matches!(
            self,
            Action::ResectStroke { .. } | Action::BladeSweep { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capsule_and_quad_geometry() {
        let c = Capsule {
            a: Vec3::ZERO,
            b: Vec3::X,
            radius_m: 0.1,
        };
        assert!(c.contains(Vec3::new(0.5, 0.09, 0.0)));
        assert!(!c.contains(Vec3::new(0.5, 0.11, 0.0)));
        assert!(c.contains(Vec3::new(1.05, 0.0, 0.0)));
        let q = BladeQuad {
            corners: [Vec3::ZERO, Vec3::X, Vec3::new(1.0, 0.0, 2.0), Vec3::Z * 2.0],
        };
        assert!((q.area() - 2.0).abs() < 1e-6);
        let names: std::collections::BTreeSet<&str> =
            ActionEndReason::ALL.iter().map(|r| r.as_str()).collect();
        assert_eq!(names.len(), ActionEndReason::ALL.len());
    }
}
