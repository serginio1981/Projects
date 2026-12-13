//! Latency probes: a log-bucket histogram of its own, sliding windows and the summaries of
//! `latency_report` (WebSocket) and `telemetry/latency` (agent).
//!
//! Nothing here reads a clock: every sample arrives with its instant. The probes are used by
//! the [`crate::Runner`] (and by part B), never inside the deterministic [`crate::Engine`].
//!
//! # Histogram and declared error
//!
//! Values are non-negative integers (nanoseconds). Values below 32 have one bucket each.
//! From 32 on, every power of two `[2^e, 2^(e+1))` is split into 32 buckets of width
//! `2^(e-5)`. A percentile is the midpoint of the bucket that holds the nearest-rank sample,
//! clamped to the exact minimum and maximum of the window. The nearest-rank sample `x` lies in
//! that bucket `[lo, lo + w)`, with `w <= lo / 32 <= x / 32`, so
//!
//! `|reported - exact| <= w / 2 <= exact / 64` (at most 1.5625 % of the exact value, and 0
//! below 32 ns).
//!
//! Values at or above `2^42` ns (about 73 minutes) share the last bucket; the exact maximum is
//! still kept. Percentiles use the nearest-rank definition of `docs/07-borde-tiempo-real.md`,
//! section 3.2: the sample at position `ceil(p × N / 100)`, counting from 1.

use starkpel_core::common::{LatencyStage, LatencyStageSummary, LatencyTargets, MAX_DURATION_US};
use starkpel_core::ids::SessionId;
use starkpel_core::mqtt::TelemetryLatency;
use starkpel_core::time::Timestamp;
use starkpel_core::ws::LatencyReport;

use crate::config::{DegradePolicyConfig, LatencyConfig};
use crate::inputs::LatencyObservation;

const SUB_BITS: u32 = 5;
const SUB: u64 = 1 << SUB_BITS;
/// Values at or above `2^MAX_EXP` share the last bucket.
const MAX_EXP: u32 = 42;
/// Number of buckets.
pub const BUCKETS: usize = (SUB + (MAX_EXP - SUB_BITS) as u64 * SUB) as usize;

/// Index of the bucket that holds `v`.
fn bucket_of(v: u64) -> usize {
    if v < SUB {
        return v as usize;
    }
    let e = 63 - v.leading_zeros();
    if e >= MAX_EXP {
        return BUCKETS - 1;
    }
    let mantissa = (v >> (e - SUB_BITS)) & (SUB - 1);
    (SUB + u64::from(e - SUB_BITS) * SUB + mantissa) as usize
}

/// Lower bound and width of bucket `i`.
fn bucket_bounds(i: usize) -> (u64, u64) {
    let i = i as u64;
    if i < SUB {
        return (i, 1);
    }
    let e = (i - SUB) / SUB + u64::from(SUB_BITS);
    let mantissa = (i - SUB) % SUB;
    let width = 1u64 << (e - u64::from(SUB_BITS));
    ((SUB + mantissa) * width, width)
}

/// A histogram with logarithmic buckets plus the exact count, sum, minimum and maximum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogHistogram {
    counts: Vec<u32>,
    count: u64,
    sum: u128,
    min: u64,
    max: u64,
}

impl Default for LogHistogram {
    fn default() -> Self {
        Self::new()
    }
}

impl LogHistogram {
    /// An empty histogram.
    #[must_use]
    pub fn new() -> Self {
        Self {
            counts: vec![0; BUCKETS],
            count: 0,
            sum: 0,
            min: u64::MAX,
            max: 0,
        }
    }

    /// Adds one sample.
    pub fn record(&mut self, value: u64) {
        let b = bucket_of(value);
        self.counts[b] = self.counts[b].saturating_add(1);
        self.count += 1;
        self.sum += u128::from(value);
        self.min = self.min.min(value);
        self.max = self.max.max(value);
    }

    /// Adds every sample of `other`.
    pub fn merge(&mut self, other: &LogHistogram) {
        for (a, b) in self.counts.iter_mut().zip(&other.counts) {
            *a = a.saturating_add(*b);
        }
        self.count += other.count;
        self.sum += other.sum;
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
    }

    /// Removes every sample.
    pub fn clear(&mut self) {
        self.counts.iter_mut().for_each(|c| *c = 0);
        self.count = 0;
        self.sum = 0;
        self.min = u64::MAX;
        self.max = 0;
    }

    /// Number of samples.
    #[must_use]
    pub const fn count(&self) -> u64 {
        self.count
    }

    /// Exact minimum, `None` when empty.
    #[must_use]
    pub fn min(&self) -> Option<u64> {
        (self.count > 0).then_some(self.min)
    }

    /// Exact maximum, `None` when empty.
    #[must_use]
    pub fn max(&self) -> Option<u64> {
        (self.count > 0).then_some(self.max)
    }

    /// Exact mean rounded down, `None` when empty.
    #[must_use]
    pub fn mean(&self) -> Option<u64> {
        (self.count > 0).then(|| (self.sum / u128::from(self.count)) as u64)
    }

    /// Nearest-rank percentile `p` (0 < p <= 100), within the declared bucket error; `None`
    /// when empty.
    #[must_use]
    pub fn percentile(&self, p: f64) -> Option<u64> {
        if self.count == 0 || !(p > 0.0 && p <= 100.0) {
            return None;
        }
        // rank = ceil(p * N / 100), computed exactly in integers for p with up to three
        // decimals (p50, p95, p99, p99.9).
        let p_milli = (p * 1000.0).round() as u128;
        let rank = (p_milli * u128::from(self.count)).div_ceil(100_000).max(1);
        let mut cumulative: u128 = 0;
        for (i, &c) in self.counts.iter().enumerate() {
            cumulative += u128::from(c);
            if cumulative >= rank {
                let (lo, width) = bucket_bounds(i);
                let mid = lo + width / 2;
                return Some(mid.clamp(self.min, self.max));
            }
        }
        Some(self.max)
    }
}

/// A sliding window made of `slots` slots of `slot_len` units each (nanoseconds or ticks).
#[derive(Debug, Clone)]
pub struct SlidingHistogram {
    slot_len: u64,
    slots: Vec<(u64, LogHistogram)>,
}

impl SlidingHistogram {
    /// A window of `window_len` units split into `slots` slots (both at least 1).
    #[must_use]
    pub fn new(window_len: u64, slots: u32) -> Self {
        let slots = u64::from(slots.max(1));
        let slot_len = window_len.max(1).div_ceil(slots).max(1);
        Self {
            slot_len,
            slots: (0..slots)
                .map(|_| (u64::MAX, LogHistogram::new()))
                .collect(),
        }
    }

    /// Length of the window, in units.
    #[must_use]
    pub fn window_len(&self) -> u64 {
        self.slot_len * self.slots.len() as u64
    }

    /// Adds a sample taken at instant `at`.
    pub fn record(&mut self, value: u64, at: u64) {
        let index = at / self.slot_len;
        let n = self.slots.len() as u64;
        let slot = &mut self.slots[(index % n) as usize];
        if slot.0 != index {
            slot.0 = index;
            slot.1.clear();
        }
        slot.1.record(value);
    }

    /// The samples of the slots that overlap `(now - window, now]`, merged.
    #[must_use]
    pub fn window(&self, now: u64) -> LogHistogram {
        let current = now / self.slot_len;
        let n = self.slots.len() as u64;
        let oldest = current.saturating_sub(n - 1);
        let mut merged = LogHistogram::new();
        for (index, h) in &self.slots {
            if *index != u64::MAX && *index >= oldest && *index <= current {
                merged.merge(h);
            }
        }
        merged
    }
}

fn ns_to_us(ns: u64) -> u64 {
    (ns / 1000).min(MAX_DURATION_US)
}

fn summary_of(stage: LatencyStage, h: &LogHistogram) -> Option<LatencyStageSummary> {
    Some(LatencyStageSummary {
        stage,
        count: h.count().clamp(1, starkpel_core::MAX_SAFE_INTEGER),
        min_us: ns_to_us(h.min()?),
        mean_us: ns_to_us(h.mean()?),
        p50_us: ns_to_us(h.percentile(50.0)?),
        p95_us: ns_to_us(h.percentile(95.0)?),
        p99_us: ns_to_us(h.percentile(99.0)?),
        max_us: ns_to_us(h.max()?),
    })
}

/// Per-stage latency probes with a reporting window (runtime clock) and the windows of the
/// degradation policy (counted in ticks).
#[derive(Debug, Clone)]
pub struct LatencyProbes {
    stages: Vec<(LatencyStage, SlidingHistogram)>,
    policy_runtime: SlidingHistogram,
    policy_tick: SlidingHistogram,
    policy_window_ticks: u64,
    tick_limit_ns: u64,
    targets: LatencyTargets,
    tick_overruns: u64,
    frames_emitted: u64,
}

impl LatencyProbes {
    /// Probes for a configuration.
    #[must_use]
    pub fn new(latency: &LatencyConfig, degrade: &DegradePolicyConfig) -> Self {
        let window_ns = u64::from(latency.report_window_ms) * 1_000_000;
        let ticks = u64::from(latency.policy_window_ticks);
        Self {
            stages: LatencyStage::ALL
                .iter()
                .map(|&s| (s, SlidingHistogram::new(window_ns, latency.window_slots)))
                .collect(),
            policy_runtime: SlidingHistogram::new(ticks, latency.window_slots),
            policy_tick: SlidingHistogram::new(ticks, latency.window_slots),
            policy_window_ticks: ticks,
            tick_limit_ns: degrade.tick_compute_p95_limit_us.saturating_mul(1000),
            targets: latency.targets(),
            tick_overruns: 0,
            frames_emitted: 0,
        }
    }

    /// Records one duration of `stage`, measured at `at_ns` (runtime clock).
    pub fn record(&mut self, stage: LatencyStage, duration_ns: u64, at_ns: u64) {
        if let Some((_, h)) = self.stages.iter_mut().find(|(s, _)| *s == stage) {
            h.record(duration_ns, at_ns);
        }
    }

    /// Records the compute time of tick `tick` (criterion B of the degradation policy). The
    /// `sim_step` stage is the simulation step alone and goes through [`Self::record`].
    pub fn record_tick_compute(&mut self, tick: u64, duration_ns: u64, _at_ns: u64) {
        self.policy_tick.record(duration_ns, tick);
    }

    /// Records one `ingress_to_frame_emit` span (criterion A of the policy as well).
    pub fn record_runtime_span(&mut self, tick: u64, duration_ns: u64, at_ns: u64) {
        self.record(LatencyStage::IngressToFrameEmit, duration_ns, at_ns);
        self.policy_runtime.record(duration_ns, tick);
    }

    /// Counts a tick that overran its period.
    pub fn note_tick_overrun(&mut self) {
        self.tick_overruns += 1;
    }

    /// Counts an emitted `scene_state`.
    pub fn note_frame_emitted(&mut self) {
        self.frames_emitted += 1;
    }

    /// Ticks that overran their period since start.
    #[must_use]
    pub const fn tick_overruns(&self) -> u64 {
        self.tick_overruns
    }

    /// One summary per stage with samples in the reporting window ending at `now_ns`.
    #[must_use]
    pub fn stage_summaries(&self, now_ns: u64) -> Vec<LatencyStageSummary> {
        self.stages
            .iter()
            .filter_map(|(stage, h)| summary_of(*stage, &h.window(now_ns)))
            .collect()
    }

    fn target_met(&self, stages: &[LatencyStageSummary]) -> Option<bool> {
        stages
            .iter()
            .find(|s| s.stage == LatencyStage::IngressToFrameEmit)
            .map(|s| s.p95_us <= self.targets.runtime_p95_us)
    }

    /// `latency_report` for the window ending at `now_ns`.
    #[must_use]
    pub fn report(&self, now_ns: u64) -> LatencyReport {
        let stages = self.stage_summaries(now_ns);
        let window_len = self.stages.first().map_or(0, |(_, h)| h.window_len());
        LatencyReport {
            window_start_ns: now_ns.saturating_sub(window_len),
            window_end_ns: now_ns,
            runtime_target_met: self.target_met(&stages),
            stages,
            targets: self.targets,
            tick_overruns: self.tick_overruns.min(starkpel_core::MAX_SAFE_INTEGER),
            frames_emitted: self.frames_emitted.min(starkpel_core::MAX_SAFE_INTEGER),
        }
    }

    /// `telemetry/latency` data for the agent: the same summaries over the reporting window,
    /// with the wall-clock start the agent supplies.
    #[must_use]
    pub fn telemetry(
        &self,
        now_ns: u64,
        window_start: Timestamp,
        window_s: u16,
        session_id: Option<SessionId>,
    ) -> TelemetryLatency {
        let stages = self.stage_summaries(now_ns);
        TelemetryLatency {
            window_start,
            window_s: window_s.clamp(1, 3600),
            session_id,
            runtime_target_met: self.target_met(&stages),
            stages,
            targets: self.targets,
        }
    }

    /// The measurements the degradation policy of the engine needs, over the policy window
    /// ending at `tick`. They enter the engine as data ([`crate::TickInputs::latency`]).
    #[must_use]
    pub fn observation(&self, tick: u64) -> LatencyObservation {
        let runtime = self.policy_runtime.window(tick);
        let compute = self.policy_tick.window(tick);
        let over_limit = {
            // Count of ticks over the limit: buckets entirely above the limit, plus the
            // partially covered bucket judged by its lower bound (conservative).
            let mut n: u64 = 0;
            for (i, &c) in compute.counts.iter().enumerate() {
                let (lo, _) = bucket_bounds(i);
                if lo > self.tick_limit_ns {
                    n += u64::from(c);
                }
            }
            n
        };
        LatencyObservation {
            runtime_p95_us: runtime.percentile(95.0).map(ns_to_us),
            tick_compute_p95_us: compute.percentile(95.0).map(ns_to_us),
            tick_compute_over_limit: u32::try_from(over_limit).unwrap_or(u32::MAX),
            window_ticks: u32::try_from(self.policy_window_ticks).unwrap_or(u32::MAX),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_are_contiguous_and_relative_width_is_bounded() {
        let mut expected_lo = 0;
        for i in 0..BUCKETS {
            let (lo, w) = bucket_bounds(i);
            assert_eq!(lo, expected_lo, "bucket {i}");
            assert!(w * 32 <= lo.max(32), "bucket {i}: width {w} lower {lo}");
            assert_eq!(bucket_of(lo), i);
            assert_eq!(bucket_of(lo + w - 1), i);
            expected_lo = lo + w;
        }
        assert_eq!(expected_lo, 1u64 << MAX_EXP);
        assert_eq!(bucket_of(u64::MAX), BUCKETS - 1);
    }

    #[test]
    fn empty_and_single_sample() {
        let mut h = LogHistogram::new();
        assert_eq!(h.percentile(50.0), None);
        h.record(12_345);
        for p in [1.0, 50.0, 95.0, 100.0] {
            assert_eq!(h.percentile(p), Some(12_345));
        }
        assert_eq!(h.mean(), Some(12_345));
    }

    #[test]
    fn sliding_window_forgets_old_slots() {
        let mut s = SlidingHistogram::new(100, 10);
        s.record(5, 0);
        s.record(7, 95);
        assert_eq!(s.window(99).count(), 2);
        assert_eq!(s.window(105).count(), 1);
        assert_eq!(s.window(500).count(), 0);
    }
}
