//! Per-hand tracking: plausibility checks, confidence gate with hysteresis, 1€ filter, lost
//! and recovered tracking, and the short history used by the targeting metrics.
//!
//! Timing rules (architecture document, sections 6 and 7.2): the 1€ filter uses the
//! differences of `t_capture_ns`; "lost" and "recovered" are counted in ticks.

use std::collections::VecDeque;

use glam::Vec3;
use serde::{Deserialize, Serialize};
use starkpel_core::hand::{Hand, HandJoint, Handedness, JOINT_COUNT};

use crate::config::{ensure, in_range, ConfigError};
use crate::features::{FeatureParams, HandFeatures};
use crate::filter::{JointFilter, OneEuroParams};

/// Configuration of the per-hand tracking.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TrackingConfig {
    /// A hand outside the gate enters it when its confidence is at least this value.
    pub confidence_enter: f32,
    /// A hand inside the gate leaves it when its confidence drops below this value.
    pub confidence_exit: f32,
    /// A hand observation older than this when it enters the loop (`t_ingress - t_capture`)
    /// is not used; nor one captured more than this after it entered the loop (clock error).
    pub max_frame_age_ms: u32,
    /// A frame in which some joint moved faster than this since the previous accepted frame
    /// of the same hand is discarded.
    pub max_joint_speed_m_s: f32,
    /// The hand is lost after this many ticks without an accepted observation.
    pub lost_after_ticks: u32,
    /// After being lost, the hand must be tracked this many ticks before a gesture can start.
    pub recover_ticks: u32,
    /// Plausible range of the hand scale (mean wrist-to-knuckle distance), metres.
    pub min_hand_scale_m: f32,
    /// See `min_hand_scale_m`.
    pub max_hand_scale_m: f32,
    /// Joints farther than this from the table origin on any axis are implausible, metres.
    pub max_abs_coordinate_m: f32,
}

impl TrackingConfig {
    /// Default values (provisional; architecture document, section 7.2, for the gate,
    /// frame age, plausibility and lost/recovered ticks).
    pub const DEFAULT: TrackingConfig = TrackingConfig {
        confidence_enter: 0.70,
        confidence_exit: 0.50,
        max_frame_age_ms: 50,
        max_joint_speed_m_s: 8.0,
        lost_after_ticks: 12,
        recover_ticks: 36,
        min_hand_scale_m: 0.04,
        max_hand_scale_m: 0.25,
        max_abs_coordinate_m: 10.0,
    };

    /// Checks ranges and order.
    pub fn validate(&self) -> Result<(), ConfigError> {
        ensure(
            in_range(f64::from(self.confidence_exit), 0.0, 1.0),
            "tracking.confidence_exit",
            "must be in [0, 1]",
        )?;
        ensure(
            in_range(f64::from(self.confidence_enter), 0.0, 1.0)
                && self.confidence_enter >= self.confidence_exit,
            "tracking.confidence_enter",
            "must be in [0, 1] and not below confidence_exit",
        )?;
        ensure(
            self.max_frame_age_ms >= 1,
            "tracking.max_frame_age_ms",
            "must be at least 1",
        )?;
        ensure(
            in_range(f64::from(self.max_joint_speed_m_s), 1e-3, 1e3),
            "tracking.max_joint_speed_m_s",
            "must be in [0.001, 1000] m/s",
        )?;
        ensure(
            self.lost_after_ticks >= 1,
            "tracking.lost_after_ticks",
            "must be at least 1",
        )?;
        ensure(
            in_range(f64::from(self.min_hand_scale_m), 1e-3, 1.0),
            "tracking.min_hand_scale_m",
            "must be in [0.001, 1] m",
        )?;
        ensure(
            in_range(f64::from(self.max_hand_scale_m), 1e-3, 1.0)
                && self.max_hand_scale_m > self.min_hand_scale_m,
            "tracking.max_hand_scale_m",
            "must be in [0.001, 1] m and greater than min_hand_scale_m",
        )?;
        ensure(
            in_range(f64::from(self.max_abs_coordinate_m), 0.01, 1e6),
            "tracking.max_abs_coordinate_m",
            "must be in [0.01, 1e6] m",
        )
    }
}

impl Default for TrackingConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Tracking state of one hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrackState {
    /// No accepted observation for `lost_after_ticks` ticks (or never).
    Lost,
    /// Accepted again after being lost; gestures cannot start yet.
    Recovering,
    /// Tracked; gestures can start.
    Tracked,
}

/// Why a hand observation was not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rejection {
    /// Confidence or a coordinate is NaN or infinite.
    NonFinite,
    /// A coordinate is outside `max_abs_coordinate_m`.
    OutOfRange,
    /// The frame lists this handedness more than once (contract violation).
    Duplicate,
    /// Captured no later than the previous observation of this hand.
    NotLater,
    /// Captured after it entered the loop by more than `max_frame_age_ms`.
    FromTheFuture,
    /// Older than `max_frame_age_ms` when it entered the loop.
    Stale,
    /// Below the confidence gate.
    LowConfidence,
    /// Some joint moved faster than `max_joint_speed_m_s`.
    Implausible,
    /// Hand scale outside the plausible range, or geometry without a palm plane.
    Degenerate,
}

/// Counters of one tracker since it was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrackerCounters {
    /// Observations accepted.
    pub accepted: u64,
    /// Rejected: non-finite values.
    pub non_finite: u64,
    /// Rejected: coordinates out of range.
    pub out_of_range: u64,
    /// Rejected: handedness repeated in the frame.
    pub duplicate: u64,
    /// Rejected: capture time not later than the previous one.
    pub not_later: u64,
    /// Rejected: capture time after ingress.
    pub from_the_future: u64,
    /// Rejected: too old.
    pub stale: u64,
    /// Rejected: below the confidence gate.
    pub low_confidence: u64,
    /// Rejected: implausible speed.
    pub implausible: u64,
    /// Rejected: degenerate geometry or implausible scale.
    pub degenerate: u64,
    /// Times the hand was declared lost.
    pub losses: u64,
}

impl TrackerCounters {
    fn count(&mut self, rejection: Rejection) {
        let slot = match rejection {
            Rejection::NonFinite => &mut self.non_finite,
            Rejection::OutOfRange => &mut self.out_of_range,
            Rejection::Duplicate => &mut self.duplicate,
            Rejection::NotLater => &mut self.not_later,
            Rejection::FromTheFuture => &mut self.from_the_future,
            Rejection::Stale => &mut self.stale,
            Rejection::LowConfidence => &mut self.low_confidence,
            Rejection::Implausible => &mut self.implausible,
            Rejection::Degenerate => &mut self.degenerate,
        };
        *slot += 1;
    }
}

/// One observation of a hand, with the frame it came in.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Observation<'a> {
    pub hand: &'a Hand,
    pub frame_id: u64,
    pub t_capture_ns: u64,
    pub t_ingress_ns: u64,
}

/// What happened to a tracker during one tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct TickReport {
    /// At least one observation was accepted in this tick.
    pub fresh: bool,
    /// The hand was lost and an observation was accepted again in this tick.
    pub reacquired: bool,
    /// The hand was declared lost in this tick.
    pub lost: bool,
}

/// Raw and filtered index tip at one accepted observation.
#[derive(Debug, Clone, Copy, PartialEq)]
struct TipSample {
    tick: u64,
    raw: Vec3,
    filtered: Vec3,
}

const HISTORY_CAPACITY: usize = 64;

/// Statistics of the index tip over a window of ticks.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TipStats {
    /// Observations in the window.
    pub samples: usize,
    /// RMS of `raw - filtered` (high-frequency part removed by the filter), metres.
    pub tremor_rms_m: Option<f32>,
    /// Standard deviation of the filtered position, metres.
    pub jitter_std_m: Option<f32>,
}

/// Tracker of one hand.
#[derive(Debug, Clone)]
pub struct HandTracker {
    handedness: Handedness,
    config: TrackingConfig,
    feature_params: FeatureParams,
    filter: JointFilter,
    state: TrackState,
    gate_open: bool,
    reacquired_tick: u64,
    last_valid_tick: Option<u64>,
    last_seen_t_capture: Option<u64>,
    last_accepted: Option<(u64, [Vec3; JOINT_COUNT])>,
    palm_prev: Option<(u64, Vec3)>,
    palm_velocity: Vec3,
    filtered: Option<[Vec3; JOINT_COUNT]>,
    features: Option<HandFeatures>,
    last_frame_id: u64,
    last_t_capture_ns: u64,
    confidence: f32,
    history: VecDeque<TipSample>,
    fresh: bool,
    reacquired: bool,
    counters: TrackerCounters,
}

impl HandTracker {
    pub(crate) fn new(
        handedness: Handedness,
        config: TrackingConfig,
        filter: OneEuroParams,
        feature_params: FeatureParams,
    ) -> Self {
        Self {
            handedness,
            config,
            feature_params,
            filter: JointFilter::with_valid_params(filter),
            state: TrackState::Lost,
            gate_open: false,
            reacquired_tick: 0,
            last_valid_tick: None,
            last_seen_t_capture: None,
            last_accepted: None,
            palm_prev: None,
            palm_velocity: Vec3::ZERO,
            filtered: None,
            features: None,
            last_frame_id: 0,
            last_t_capture_ns: 0,
            confidence: 0.0,
            history: VecDeque::with_capacity(HISTORY_CAPACITY),
            fresh: false,
            reacquired: false,
            counters: TrackerCounters::default(),
        }
    }

    /// Which hand.
    #[must_use]
    pub fn handedness(&self) -> Handedness {
        self.handedness
    }

    /// Tracking state.
    #[must_use]
    pub fn state(&self) -> TrackState {
        self.state
    }

    /// Features of the last accepted observation, while the hand is not lost.
    #[must_use]
    pub fn features(&self) -> Option<&HandFeatures> {
        self.features.as_ref()
    }

    /// Filtered hand (contract `Hand`) of the last accepted observation, while not lost.
    #[must_use]
    pub fn filtered_hand(&self) -> Option<Hand> {
        self.filtered
            .map(|joints| Hand::from_vec3(self.handedness, self.confidence, &joints))
    }

    /// `frame_id` and `t_capture_ns` of the last accepted observation (0 before any).
    #[must_use]
    pub fn last_frame(&self) -> (u64, u64) {
        (self.last_frame_id, self.last_t_capture_ns)
    }

    /// Confidence of the last accepted observation.
    #[must_use]
    pub fn confidence(&self) -> f32 {
        self.confidence
    }

    /// Counters since creation.
    #[must_use]
    pub fn counters(&self) -> TrackerCounters {
        self.counters
    }

    /// Counts an observation refused before reaching the tracker.
    pub(crate) fn reject(&mut self, rejection: Rejection) {
        self.counters.count(rejection);
    }

    /// Validates, filters and stores one observation.
    pub(crate) fn observe(&mut self, tick: u64, obs: Observation<'_>) -> Result<(), Rejection> {
        let result = self.try_observe(tick, obs);
        match result {
            Ok(()) => self.counters.accepted += 1,
            Err(rejection) => self.counters.count(rejection),
        }
        result
    }

    fn try_observe(&mut self, tick: u64, obs: Observation<'_>) -> Result<(), Rejection> {
        let hand = obs.hand;
        let raw: [Vec3; JOINT_COUNT] = hand.joints_vec3();
        if !hand.confidence.is_finite() || raw.iter().any(|j| !j.is_finite()) {
            return Err(Rejection::NonFinite);
        }
        let limit = self.config.max_abs_coordinate_m;
        if raw.iter().any(|j| j.abs().max_element() > limit) {
            return Err(Rejection::OutOfRange);
        }
        let max_age_ns = u64::from(self.config.max_frame_age_ms) * 1_000_000;
        if obs.t_capture_ns > obs.t_ingress_ns.saturating_add(max_age_ns) {
            return Err(Rejection::FromTheFuture);
        }
        if obs.t_ingress_ns.saturating_sub(obs.t_capture_ns) > max_age_ns {
            return Err(Rejection::Stale);
        }
        if self
            .last_seen_t_capture
            .is_some_and(|last| obs.t_capture_ns <= last)
        {
            return Err(Rejection::NotLater);
        }
        self.last_seen_t_capture = Some(obs.t_capture_ns);

        // Confidence gate with hysteresis.
        if self.gate_open {
            if hand.confidence < self.config.confidence_exit {
                self.gate_open = false;
                return Err(Rejection::LowConfidence);
            }
        } else if hand.confidence >= self.config.confidence_enter {
            self.gate_open = true;
        } else {
            return Err(Rejection::LowConfidence);
        }

        if let Some((t_prev, prev)) = &self.last_accepted {
            // `t_capture_ns > t_prev` holds: `last_seen_t_capture` is at least `t_prev`.
            let dt_s = (obs.t_capture_ns - t_prev) as f32 * 1e-9;
            let max_step = raw
                .iter()
                .zip(prev)
                .map(|(a, b)| a.distance(*b))
                .fold(0.0f32, f32::max);
            if max_step > self.config.max_joint_speed_m_s * dt_s {
                return Err(Rejection::Implausible);
            }
        }

        let wrist = raw[HandJoint::Wrist.index()];
        let scale = [
            HandJoint::IndexProximal,
            HandJoint::MiddleProximal,
            HandJoint::RingProximal,
            HandJoint::LittleProximal,
        ]
        .iter()
        .map(|k| raw[k.index()].distance(wrist))
        .sum::<f32>()
            / 4.0;
        if !(scale >= self.config.min_hand_scale_m && scale <= self.config.max_hand_scale_m) {
            return Err(Rejection::Degenerate);
        }

        let filtered = self
            .filter
            .update(obs.t_capture_ns, &raw)
            .ok_or(Rejection::NonFinite)?;
        let palm = filtered[HandJoint::Palm.index()];
        let velocity = match self.palm_prev {
            Some((t_prev, p_prev)) if obs.t_capture_ns > t_prev => {
                (palm - p_prev) / ((obs.t_capture_ns - t_prev) as f32 * 1e-9)
            }
            _ => self.palm_velocity,
        };
        let features =
            HandFeatures::compute(&filtered, self.handedness, velocity, &self.feature_params)
                .map_err(|_| Rejection::Degenerate)?;

        // Accepted.
        self.palm_prev = Some((obs.t_capture_ns, palm));
        self.palm_velocity = features.palm_velocity;
        self.last_accepted = Some((obs.t_capture_ns, raw));
        self.filtered = Some(filtered);
        self.features = Some(features);
        self.last_frame_id = obs.frame_id;
        self.last_t_capture_ns = obs.t_capture_ns;
        self.confidence = hand.confidence;
        self.last_valid_tick = Some(tick);
        self.fresh = true;
        if self.history.len() == HISTORY_CAPACITY {
            self.history.pop_front();
        }
        self.history.push_back(TipSample {
            tick,
            raw: raw[HandJoint::IndexTip.index()],
            filtered: filtered[HandJoint::IndexTip.index()],
        });
        if self.state == TrackState::Lost {
            self.state = TrackState::Recovering;
            self.reacquired_tick = tick;
            self.reacquired = true;
        }
        Ok(())
    }

    /// Ends the tick: declares the hand lost or tracked according to the tick counts.
    pub(crate) fn finish_tick(&mut self, tick: u64) -> TickReport {
        let mut report = TickReport {
            fresh: std::mem::take(&mut self.fresh),
            reacquired: std::mem::take(&mut self.reacquired),
            lost: false,
        };
        if self.state != TrackState::Lost {
            let since_valid = self
                .last_valid_tick
                .map_or(u64::MAX, |last| tick.saturating_sub(last));
            if since_valid >= u64::from(self.config.lost_after_ticks) {
                self.lose();
                report.lost = true;
                report.fresh = false;
            }
        }
        if self.state == TrackState::Recovering
            && tick.saturating_sub(self.reacquired_tick) >= u64::from(self.config.recover_ticks)
        {
            self.state = TrackState::Tracked;
        }
        report
    }

    /// Declares the hand lost now (also used by the engine when it resets).
    pub(crate) fn lose(&mut self) {
        if self.state != TrackState::Lost {
            self.counters.losses += 1;
        }
        self.state = TrackState::Lost;
        self.gate_open = false;
        self.filter.reset();
        self.last_valid_tick = None;
        self.last_seen_t_capture = None;
        self.last_accepted = None;
        self.palm_prev = None;
        self.palm_velocity = Vec3::ZERO;
        self.filtered = None;
        self.features = None;
        self.history.clear();
        self.fresh = false;
        self.reacquired = false;
    }

    /// Tremor and jitter of the index tip over the ticks `[tick - window_ticks, tick]`.
    #[must_use]
    pub fn tip_stats(&self, tick: u64, window_ticks: u32) -> TipStats {
        let from = tick.saturating_sub(u64::from(window_ticks));
        let samples: Vec<&TipSample> = self
            .history
            .iter()
            .filter(|s| s.tick >= from && s.tick <= tick)
            .collect();
        let n = samples.len();
        if n < 2 {
            return TipStats {
                samples: n,
                tremor_rms_m: None,
                jitter_std_m: None,
            };
        }
        let nf = n as f32;
        let tremor = (samples
            .iter()
            .map(|s| s.raw.distance_squared(s.filtered))
            .sum::<f32>()
            / nf)
            .sqrt();
        let mean = samples.iter().map(|s| s.filtered).sum::<Vec3>() / nf;
        let jitter = (samples
            .iter()
            .map(|s| s.filtered.distance_squared(mean))
            .sum::<f32>()
            / nf)
            .sqrt();
        TipStats {
            samples: n,
            tremor_rms_m: tremor.is_finite().then_some(tremor),
            jitter_std_m: jitter.is_finite().then_some(jitter),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;
    use starkpel_core::synth_hand::{PoseKind, SynthHand};

    const TICK_NS: u64 = 8_333_333;

    fn tracker() -> HandTracker {
        HandTracker::new(
            Handedness::Right,
            TrackingConfig::DEFAULT,
            OneEuroParams::DEFAULT,
            FeatureParams::DEFAULT,
        )
    }

    fn hand(confidence: f32, x: f32) -> Hand {
        let mut h = SynthHand::embedded().pose(
            PoseKind::Open,
            Handedness::Right,
            Vec3::new(x, 0.2, 0.0),
            Quat::IDENTITY,
        );
        h.confidence = confidence;
        h
    }

    fn obs(h: &Hand, tick: u64) -> Observation<'_> {
        Observation {
            hand: h,
            frame_id: tick,
            t_capture_ns: 1_000_000_000 + tick * TICK_NS,
            t_ingress_ns: 1_000_000_000 + tick * TICK_NS + 1_000_000,
        }
    }

    #[test]
    fn confidence_gate_has_hysteresis() {
        let mut t = tracker();
        let below_enter = hand(0.6, 0.0);
        assert_eq!(
            t.observe(1, obs(&below_enter, 1)),
            Err(Rejection::LowConfidence)
        );
        let enter = hand(0.7, 0.0);
        assert_eq!(t.observe(2, obs(&enter, 2)), Ok(()));
        // Inside the gate, 0.6 and 0.5 still pass; 0.49 closes it.
        assert_eq!(t.observe(3, obs(&below_enter, 3)), Ok(()));
        assert_eq!(t.observe(4, obs(&hand(0.5, 0.0), 4)), Ok(()));
        assert_eq!(
            t.observe(5, obs(&hand(0.49, 0.0), 5)),
            Err(Rejection::LowConfidence)
        );
        // Closed again: 0.6 is not enough to reopen it.
        assert_eq!(
            t.observe(6, obs(&below_enter, 6)),
            Err(Rejection::LowConfidence)
        );
        assert_eq!(t.observe(7, obs(&enter, 7)), Ok(()));
    }

    #[test]
    fn lost_and_recovered_by_ticks() {
        let mut t = tracker();
        let h = hand(1.0, 0.0);
        assert_eq!(t.observe(10, obs(&h, 10)), Ok(()));
        let r = t.finish_tick(10);
        assert!(r.fresh && r.reacquired && !r.lost);
        assert_eq!(t.state(), TrackState::Recovering);
        // Observed every tick: tracked 36 ticks after the reacquisition.
        for tick in 11..46 {
            t.observe(tick, obs(&h, tick)).unwrap();
            t.finish_tick(tick);
            assert_eq!(t.state(), TrackState::Recovering, "tick {tick}");
        }
        t.observe(46, obs(&h, 46)).unwrap();
        t.finish_tick(46);
        assert_eq!(t.state(), TrackState::Tracked);
        // Eleven ticks without observations keep it; the twelfth loses it.
        for tick in 47..58 {
            assert!(!t.finish_tick(tick).lost);
        }
        assert!(t.finish_tick(58).lost);
        assert_eq!(t.state(), TrackState::Lost);
        assert!(t.features().is_none());
        assert_eq!(t.counters().losses, 1);
    }

    #[test]
    fn hostile_observations_are_rejected_and_counted() {
        let mut t = tracker();
        let good = hand(1.0, 0.0);
        let mut nan = good;
        nan.joints[4][1] = f32::NAN;
        assert_eq!(t.observe(1, obs(&nan, 1)), Err(Rejection::NonFinite));
        let mut far = good;
        far.joints[0][0] = 1e30;
        assert_eq!(t.observe(1, obs(&far, 1)), Err(Rejection::OutOfRange));
        let mut future = obs(&good, 1);
        future.t_capture_ns = future.t_ingress_ns + 60_000_000;
        assert_eq!(t.observe(1, future), Err(Rejection::FromTheFuture));
        let mut stale = obs(&good, 1);
        stale.t_ingress_ns = stale.t_capture_ns + 51_000_000;
        assert_eq!(t.observe(1, stale), Err(Rejection::Stale));
        assert_eq!(t.observe(2, obs(&good, 2)), Ok(()));
        assert_eq!(t.observe(2, obs(&good, 2)), Err(Rejection::NotLater));
        assert_eq!(t.observe(3, obs(&good, 1)), Err(Rejection::NotLater));
        // 5 cm in one tick of 8.3 ms is 6 m/s: plausible. 10 cm is 12 m/s: not.
        assert_eq!(t.observe(3, obs(&hand(1.0, 0.05), 3)), Ok(()));
        assert_eq!(
            t.observe(4, obs(&hand(1.0, 0.15), 4)),
            Err(Rejection::Implausible)
        );
        let mut tiny = hand(1.0, 0.05);
        for j in &mut tiny.joints {
            j[0] *= 0.1;
            j[1] = 0.2 + (j[1] - 0.2) * 0.1;
            j[2] *= 0.1;
        }
        assert_eq!(t.observe(5, obs(&tiny, 5)), Err(Rejection::Degenerate));
        let c = t.counters();
        assert_eq!(
            (
                c.accepted,
                c.non_finite,
                c.out_of_range,
                c.from_the_future,
                c.stale
            ),
            (2, 1, 1, 1, 1)
        );
        assert_eq!((c.not_later, c.implausible, c.degenerate), (2, 1, 1));
    }

    #[test]
    fn tip_statistics_need_two_samples() {
        let mut t = tracker();
        assert_eq!(t.tip_stats(0, 12).tremor_rms_m, None);
        let h = hand(1.0, 0.0);
        t.observe(1, obs(&h, 1)).unwrap();
        assert_eq!(t.tip_stats(1, 12).samples, 1);
        t.observe(2, obs(&h, 2)).unwrap();
        let stats = t.tip_stats(2, 12);
        assert_eq!(stats.samples, 2);
        // A hand at rest: no residual and no spread.
        assert_eq!(stats.tremor_rms_m, Some(0.0));
        assert_eq!(stats.jitter_std_m, Some(0.0));
        // Outside the window.
        assert_eq!(t.tip_stats(40, 12).samples, 0);
    }
}
