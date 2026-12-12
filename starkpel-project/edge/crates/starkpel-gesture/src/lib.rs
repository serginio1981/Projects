//! Hand filtering, hand features, gesture recognizers and the interaction state machine of
//! the edge runtime.
//!
//! The crate is pure and deterministic: no clock, no threads, no I/O. Time comes from the
//! frames (`t_capture_ns`, for the 1€ filter) and from the tick number passed to each step
//! (dwell times, timers and pedal thresholds count ticks).
//!
//! Pipeline of [`InteractionEngine::step`]:
//!
//! 1. Per-hand tracking ([`tracking`]): validation, confidence gate with hysteresis,
//!    plausibility, freshness, per-joint 1€ filtering ([`filter`]), lost and recovered states.
//! 2. Features of the filtered hand ([`features::HandFeatures`]).
//! 3. Recognizers with hysteresis and dwell ([`recognizer`]), producing contract
//!    [`starkpel_core::gesture_event::GestureEvent`] values where every `start` has one `end`.
//! 4. Interaction rules (clutch, stop, tool, arming, motion scaling, snapping) producing
//!    [`Action`] values and targeting records ([`metrics`]).
//!
//! This is a research prototype, not a medical device.

pub mod actions;
pub mod config;
pub mod features;
pub mod filter;
pub mod interaction;
pub mod metrics;
pub mod pedal;
pub mod proximity;
pub mod recognizer;
pub mod tracking;

pub use actions::{
    Action, ActionEndReason, ActionOutcome, ActionPhase, BladeQuad, Capsule, ManipulationSource,
};
pub use config::{ConfigError, GestureConfig};
pub use features::{FeatureParams, HandFeatures};
pub use filter::{OneEuroFilter, OneEuroParams, OneEuroScalar, OneEuroVector};
pub use interaction::{
    AimCursor, ArmError, InteractionConfig, InteractionEngine, RuntimeGate, StepInput, StepOutput,
    TimedFrame, ToolSettings, ToolTable,
};
pub use metrics::{TargetingKind, TargetingMetrics, TargetingRecord};
pub use pedal::{next_tool, AuxPress, AuxPressDetector};
pub use proximity::{ProximityQuery, SphereSurface, SurfaceHit};
pub use recognizer::RecognizerConfig;
pub use tracking::{HandTracker, Rejection, TrackState, TrackerCounters, TrackingConfig};
