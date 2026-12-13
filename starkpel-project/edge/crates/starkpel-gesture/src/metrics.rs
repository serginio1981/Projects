//! Targeting metrics for hypothesis H3 (precision of hand pointing).
//!
//! The engine only records: every confirmed precision action produces one
//! [`TargetingRecord`], and every precision action that ends without effect counts as a
//! cancellation. Nothing here changes the behaviour of the engine.

use std::collections::BTreeMap;

use glam::Vec3;
use serde_json::Value;
use starkpel_core::common::Tool;
use starkpel_core::hand::Handedness;
use starkpel_core::session_log::{MetricSample, MetricUnit};

use crate::actions::ActionEndReason;

/// The precision action a record describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TargetingKind {
    /// A measurement point was placed.
    MeasurePoint,
    /// An annotation was placed.
    Annotation,
    /// A retraction grab started (its anchor is the confirmed point).
    RetractGrab,
    /// A resection stroke was committed (its end point is the confirmed point).
    ResectCommit,
    /// An incision started (the blade midpoint is the confirmed point).
    InciseStart,
}

impl TargetingKind {
    /// Every kind.
    pub const ALL: [TargetingKind; 5] = [
        TargetingKind::MeasurePoint,
        TargetingKind::Annotation,
        TargetingKind::RetractGrab,
        TargetingKind::ResectCommit,
        TargetingKind::InciseStart,
    ];

    /// Lowercase name (metric attribute `kind`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            TargetingKind::MeasurePoint => "measure_point",
            TargetingKind::Annotation => "annotation",
            TargetingKind::RetractGrab => "retract_grab",
            TargetingKind::ResectCommit => "resect_commit",
            TargetingKind::InciseStart => "incise_start",
        }
    }

    /// Tool of the action.
    #[must_use]
    pub const fn tool(self) -> Tool {
        match self {
            TargetingKind::MeasurePoint => Tool::Measure,
            TargetingKind::Annotation => Tool::Annotate,
            TargetingKind::RetractGrab => Tool::Retract,
            TargetingKind::ResectCommit => Tool::Resect,
            TargetingKind::InciseStart => Tool::Incise,
        }
    }
}

/// What was measured when a precision action was confirmed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TargetingRecord {
    /// Step of the confirmation.
    pub tick: u64,
    /// Capture time of the observation that confirmed it, ns.
    pub t_capture_ns: u64,
    /// Action.
    pub kind: TargetingKind,
    /// Hand.
    pub hand: Handedness,
    /// Gesture that confirmed it.
    pub gesture_id: u64,
    /// Confirmed point (after motion scaling and snapping), metres.
    pub position: Vec3,
    /// The point was snapped to the surface.
    pub snapped: bool,
    /// Distance from the unsnapped point to the surface, metres (if a surface was given).
    pub surface_distance_m: Option<f32>,
    /// Distance from the confirmed point to the target set with
    /// [`crate::InteractionEngine::set_target`], metres.
    pub target_distance_m: Option<f32>,
    /// Time from the start of the confirming gesture (or of the aiming gesture that preceded
    /// it) to the confirmation, s.
    pub time_since_gesture_start_s: f64,
    /// Tremor: RMS of the raw minus filtered index tip over the window, metres.
    pub tremor_rms_m: Option<f32>,
    /// Jitter: standard deviation of the filtered index tip over the window, metres.
    pub jitter_std_m: Option<f32>,
    /// Motion scale of the tool.
    pub motion_scale: f32,
    /// Precision actions of the same tool that ended without effect since the previous
    /// confirmation of that tool.
    pub cancellations_before: u32,
}

fn sample(
    tick: u64,
    name: &str,
    value: f64,
    unit: MetricUnit,
    attrs: &BTreeMap<String, Value>,
) -> MetricSample {
    MetricSample {
        tick,
        name: name.to_owned(),
        value,
        unit,
        attrs: attrs.clone(),
    }
}

impl TargetingRecord {
    /// The record as `metric_sample` values, for the session log. Names and units follow the
    /// architecture document (section 7.5): distances in metres (`m`), `pointing.snap_distance`
    /// for the distance to the surface and `pointing.confirm_jitter` for the jitter. Missing
    /// measurements produce no sample.
    #[must_use]
    pub fn to_metric_samples(&self) -> Vec<MetricSample> {
        let mut attrs = BTreeMap::new();
        attrs.insert("kind".to_owned(), Value::from(self.kind.as_str()));
        attrs.insert("tool".to_owned(), Value::from(self.kind.tool().as_str()));
        attrs.insert("hand".to_owned(), Value::from(self.hand.as_str()));
        attrs.insert("gesture_id".to_owned(), Value::from(self.gesture_id));
        attrs.insert("snapped".to_owned(), Value::from(self.snapped));
        attrs.insert(
            "motion_scale".to_owned(),
            Value::from(f64::from(self.motion_scale)),
        );
        let mut out = vec![
            sample(
                self.tick,
                "pointing.time_to_confirm",
                self.time_since_gesture_start_s,
                MetricUnit::S,
                &attrs,
            ),
            sample(
                self.tick,
                "pointing.cancellations",
                f64::from(self.cancellations_before),
                MetricUnit::Count,
                &attrs,
            ),
        ];
        let optional = [
            ("pointing.snap_distance", self.surface_distance_m),
            ("pointing.error_norm", self.target_distance_m),
            ("pointing.tremor_rms", self.tremor_rms_m),
            ("pointing.confirm_jitter", self.jitter_std_m),
        ];
        for (name, value) in optional {
            if let Some(v) = value.filter(|v| v.is_finite()) {
                out.push(sample(self.tick, name, f64::from(v), MetricUnit::M, &attrs));
            }
        }
        out.retain(|s| s.value.is_finite());
        out
    }
}

/// Running summary of the targeting records of a session.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TargetingMetrics {
    /// Confirmed precision actions per kind.
    pub confirmed: BTreeMap<TargetingKind, u64>,
    /// Precision actions that ended without effect, per end reason.
    pub cancellations: BTreeMap<ActionEndReason, u64>,
    pending_cancellations: BTreeMap<Tool, u32>,
    /// Target used for `target_distance_m`.
    pub target: Option<Vec3>,
}

impl TargetingMetrics {
    /// Total of cancellations.
    #[must_use]
    pub fn cancellation_count(&self) -> u64 {
        self.cancellations.values().sum()
    }

    /// Total of confirmations.
    #[must_use]
    pub fn confirmed_count(&self) -> u64 {
        self.confirmed.values().sum()
    }

    pub(crate) fn cancelled(&mut self, tool: Tool, reason: ActionEndReason) {
        *self.cancellations.entry(reason).or_insert(0) += 1;
        let pending = self.pending_cancellations.entry(tool).or_insert(0);
        *pending = pending.saturating_add(1);
    }

    /// Completes a record (target distance and pending cancellations) and counts it.
    pub(crate) fn confirm(&mut self, mut record: TargetingRecord) -> TargetingRecord {
        record.target_distance_m = self.target.map(|t| t.distance(record.position));
        record.cancellations_before = self
            .pending_cancellations
            .insert(record.kind.tool(), 0)
            .unwrap_or(0);
        *self.confirmed.entry(record.kind).or_insert(0) += 1;
        record
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use starkpel_core::Validate;

    #[test]
    fn records_become_valid_metric_samples() {
        let mut metrics = TargetingMetrics {
            target: Some(Vec3::new(0.0, 0.0, 0.003)),
            ..TargetingMetrics::default()
        };
        metrics.cancelled(Tool::Measure, ActionEndReason::TrackingLost);
        metrics.cancelled(Tool::Retract, ActionEndReason::ClutchReleased);
        let record = metrics.confirm(TargetingRecord {
            tick: 10,
            t_capture_ns: 1,
            kind: TargetingKind::MeasurePoint,
            hand: Handedness::Right,
            gesture_id: 4,
            position: Vec3::ZERO,
            snapped: true,
            surface_distance_m: Some(0.002),
            target_distance_m: None,
            time_since_gesture_start_s: 0.5,
            tremor_rms_m: Some(0.0004),
            jitter_std_m: None,
            motion_scale: 1.0,
            cancellations_before: 0,
        });
        assert_eq!(record.cancellations_before, 1);
        assert!((record.target_distance_m.unwrap() - 0.003).abs() < 1e-7);
        let samples = record.to_metric_samples();
        assert_eq!(samples.len(), 5);
        let snap = samples
            .iter()
            .find(|s| s.name == "pointing.snap_distance")
            .unwrap();
        assert_eq!(snap.unit, MetricUnit::M);
        assert!((snap.value - 0.002).abs() < 1e-9);
        let error = samples
            .iter()
            .find(|s| s.name == "pointing.error_norm")
            .unwrap();
        assert_eq!(error.unit, MetricUnit::M);
        for s in &samples {
            s.validate().unwrap();
        }
        assert_eq!(metrics.cancellation_count(), 2);
        assert_eq!(metrics.confirmed_count(), 1);
    }
}
