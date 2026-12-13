//! 1€ (One Euro) filter: a first-order low-pass filter whose cutoff frequency grows with the
//! filtered speed of the signal.
//!
//! For each sample `x` taken at time `t` (seconds), with `te = t - t_prev`:
//!
//! ```text
//! alpha(fc)  = r / (r + 1),  r = 2 * pi * fc * te
//! dx         = (x - x_hat_prev) / te
//! dx_hat     = dx_hat_prev + alpha(d_cutoff) * (dx - dx_hat_prev)
//! fc         = min_cutoff + beta * |dx_hat|
//! x_hat      = x_hat_prev + alpha(fc) * (x - x_hat_prev)
//! ```
//!
//! The derivative uses the previous *filtered* value. The first sample initialises the filter
//! (`x_hat = x`, `dx_hat = 0`). For vectors, `|dx_hat|` is the Euclidean norm and one cutoff
//! applies to the three components.
//!
//! Irregular intervals are handled by computing `alpha` from the actual interval. A sample whose
//! time is not later than the previous accepted one (interval zero or negative) and a sample
//! with a non-finite value are ignored: the estimate does not change and the call returns it.
//! Arithmetic is in `f64`; no input can make the estimate NaN.

use std::f64::consts::PI;
use std::fmt;

use glam::{DVec3, Vec3};
use serde::{Deserialize, Serialize};
use starkpel_core::hand::JOINT_COUNT;

use crate::config::{ensure, in_range, ConfigError};

/// Parameters of a 1€ filter.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OneEuroParams {
    /// Cutoff frequency at zero speed, Hz. Lower: less jitter at rest, more lag.
    pub min_cutoff_hz: f64,
    /// Growth of the cutoff with the filtered speed, Hz per (unit of the signal per second);
    /// for joint positions, Hz per m/s. Higher: less lag when moving fast.
    pub beta: f64,
    /// Cutoff frequency of the derivative filter, Hz.
    pub d_cutoff_hz: f64,
}

impl OneEuroParams {
    /// Default values (provisional, to calibrate with users).
    ///
    /// `beta` is in Hz per m/s because the joints are in metres: with 10, the cutoff is about
    /// 6 Hz at 0.5 m/s. The architecture document proposes 0.05, which in metres leaves the
    /// cutoff near `min_cutoff_hz` at any hand speed (see the README for the measured lag).
    pub const DEFAULT: OneEuroParams = OneEuroParams {
        min_cutoff_hz: 1.0,
        beta: 10.0,
        d_cutoff_hz: 1.0,
    };

    /// Checks that the parameters give a usable filter.
    pub fn validate(&self) -> Result<(), ConfigError> {
        ensure(
            in_range(self.min_cutoff_hz, 1e-6, 1e4),
            "filter.min_cutoff_hz",
            "must be finite and in [1e-6, 1e4] Hz",
        )?;
        ensure(
            in_range(self.beta, 0.0, 1e6),
            "filter.beta",
            "must be finite and in [0, 1e6]",
        )?;
        ensure(
            in_range(self.d_cutoff_hz, 1e-6, 1e4),
            "filter.d_cutoff_hz",
            "must be finite and in [1e-6, 1e4] Hz",
        )
    }
}

impl Default for OneEuroParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Smoothing factor of an exponential low-pass filter with cutoff `cutoff_hz` for a sample
/// interval of `dt_s` seconds: `r / (r + 1)` with `r = 2 * pi * cutoff_hz * dt_s`.
#[must_use]
pub fn smoothing_factor(dt_s: f64, cutoff_hz: f64) -> f64 {
    let r = 2.0 * PI * cutoff_hz * dt_s;
    r / (r + 1.0)
}

/// A value the filter can smooth: a scalar or a 3-vector, in double precision.
pub trait FilterValue: Copy + PartialEq + fmt::Debug {
    /// The zero value (initial derivative).
    const ZERO: Self;
    /// `self + alpha * (target - self)`.
    fn blend(self, target: Self, alpha: f64) -> Self;
    /// `(self - earlier) / dt_s`.
    fn rate_since(self, earlier: Self, dt_s: f64) -> Self;
    /// Absolute value or Euclidean norm.
    fn magnitude(self) -> f64;
    /// Every component is finite.
    fn all_finite(self) -> bool;
}

impl FilterValue for f64 {
    const ZERO: Self = 0.0;

    fn blend(self, target: Self, alpha: f64) -> Self {
        self + alpha * (target - self)
    }

    fn rate_since(self, earlier: Self, dt_s: f64) -> Self {
        (self - earlier) / dt_s
    }

    fn magnitude(self) -> f64 {
        self.abs()
    }

    fn all_finite(self) -> bool {
        self.is_finite()
    }
}

impl FilterValue for DVec3 {
    const ZERO: Self = DVec3::ZERO;

    fn blend(self, target: Self, alpha: f64) -> Self {
        self + (target - self) * alpha
    }

    fn rate_since(self, earlier: Self, dt_s: f64) -> Self {
        (self - earlier) / dt_s
    }

    fn magnitude(self) -> f64 {
        self.length()
    }

    fn all_finite(self) -> bool {
        self.is_finite()
    }
}

/// What the filter did with a sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleUse {
    /// First accepted sample: the estimate is the sample itself.
    Initialized,
    /// Normal update.
    Filtered,
    /// Ignored: a component is NaN or infinite.
    IgnoredNonFinite,
    /// Ignored: same time as the previous accepted sample (interval zero).
    IgnoredSameTime,
    /// Ignored: earlier than the previous accepted sample (negative interval).
    IgnoredEarlierTime,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct State<T> {
    t_ns: u64,
    x: T,
    dx: T,
}

/// A 1€ filter over a scalar (`f64`) or a vector (`DVec3`).
#[derive(Debug, Clone, PartialEq)]
pub struct OneEuroFilter<T: FilterValue> {
    params: OneEuroParams,
    state: Option<State<T>>,
    ignored: u64,
}

/// Scalar 1€ filter.
pub type OneEuroScalar = OneEuroFilter<f64>;
/// Vector 1€ filter (one cutoff for the three components).
pub type OneEuroVector = OneEuroFilter<DVec3>;

impl<T: FilterValue> OneEuroFilter<T> {
    /// A filter with validated parameters.
    pub fn new(params: OneEuroParams) -> Result<Self, ConfigError> {
        params.validate()?;
        Ok(Self::with_valid_params(params))
    }

    /// For callers that validated the parameters already (the whole configuration).
    pub(crate) fn with_valid_params(params: OneEuroParams) -> Self {
        Self {
            params,
            state: None,
            ignored: 0,
        }
    }

    /// Parameters in use.
    #[must_use]
    pub fn params(&self) -> OneEuroParams {
        self.params
    }

    /// Forgets the history; the next finite sample initialises the filter again.
    pub fn reset(&mut self) {
        self.state = None;
    }

    /// Current estimate, if any finite sample was accepted.
    #[must_use]
    pub fn value(&self) -> Option<T> {
        self.state.map(|s| s.x)
    }

    /// Current filtered derivative (units per second), if initialised.
    #[must_use]
    pub fn derivative(&self) -> Option<T> {
        self.state.map(|s| s.dx)
    }

    /// Number of samples ignored since creation (non-finite or not later in time).
    #[must_use]
    pub fn ignored_samples(&self) -> u64 {
        self.ignored
    }

    /// Feeds a sample taken at `t_ns` nanoseconds; returns the estimate after it (`None` only
    /// while no finite sample has been accepted).
    pub fn update(&mut self, t_ns: u64, x: T) -> Option<T> {
        self.update_detailed(t_ns, x).0
    }

    /// [`OneEuroFilter::update`], also telling what was done with the sample.
    pub fn update_detailed(&mut self, t_ns: u64, x: T) -> (Option<T>, SampleUse) {
        if !x.all_finite() {
            self.ignored += 1;
            return (self.value(), SampleUse::IgnoredNonFinite);
        }
        let Some(prev) = self.state else {
            self.state = Some(State {
                t_ns,
                x,
                dx: T::ZERO,
            });
            return (Some(x), SampleUse::Initialized);
        };
        if t_ns <= prev.t_ns {
            self.ignored += 1;
            let reason = if t_ns == prev.t_ns {
                SampleUse::IgnoredSameTime
            } else {
                SampleUse::IgnoredEarlierTime
            };
            return (Some(prev.x), reason);
        }
        // u64 nanoseconds to f64 seconds: exact below 2^53 ns, which the contracts guarantee.
        let dt_s = (t_ns - prev.t_ns) as f64 * 1e-9;
        let dx = x.rate_since(prev.x, dt_s);
        let dx_hat = prev
            .dx
            .blend(dx, smoothing_factor(dt_s, self.params.d_cutoff_hz));
        let cutoff = self.params.min_cutoff_hz + self.params.beta * dx_hat.magnitude();
        let x_hat = prev.x.blend(x, smoothing_factor(dt_s, cutoff));
        if !x_hat.all_finite() || !dx_hat.all_finite() {
            // Unreachable with validated parameters and finite input below 1e150; kept so that
            // no input can poison the state.
            self.ignored += 1;
            return (Some(prev.x), SampleUse::IgnoredNonFinite);
        }
        self.state = Some(State {
            t_ns,
            x: x_hat,
            dx: dx_hat,
        });
        (Some(x_hat), SampleUse::Filtered)
    }
}

impl OneEuroFilter<DVec3> {
    /// [`OneEuroFilter::update`] for a single-precision vector.
    pub fn update_vec3(&mut self, t_ns: u64, x: Vec3) -> Option<Vec3> {
        self.update(t_ns, x.as_dvec3()).map(|v| v.as_vec3())
    }
}

/// One vector 1€ filter per joint of a hand.
#[derive(Debug, Clone, PartialEq)]
pub struct JointFilter {
    joints: [OneEuroVector; JOINT_COUNT],
}

impl JointFilter {
    /// A filter for the 26 joints with validated parameters.
    pub fn new(params: OneEuroParams) -> Result<Self, ConfigError> {
        params.validate()?;
        Ok(Self::with_valid_params(params))
    }

    pub(crate) fn with_valid_params(params: OneEuroParams) -> Self {
        Self {
            joints: std::array::from_fn(|_| OneEuroVector::with_valid_params(params)),
        }
    }

    /// Forgets the history of every joint.
    pub fn reset(&mut self) {
        for f in &mut self.joints {
            f.reset();
        }
    }

    /// Filters the 26 joints of one sample. Returns `None` if some joint has never received a
    /// finite value (which cannot happen when the caller only passes finite joints).
    pub fn update(
        &mut self,
        t_ns: u64,
        joints: &[Vec3; JOINT_COUNT],
    ) -> Option<[Vec3; JOINT_COUNT]> {
        let mut out = [Vec3::ZERO; JOINT_COUNT];
        for ((dst, filter), joint) in out.iter_mut().zip(&mut self.joints).zip(joints) {
            *dst = filter.update_vec3(t_ns, *joint)?;
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoothing_factor_limits() {
        assert_eq!(smoothing_factor(0.0, 1.0), 0.0);
        assert!((smoothing_factor(1.0 / (2.0 * PI), 1.0) - 0.5).abs() < 1e-15);
        assert!(smoothing_factor(1e9, 1.0) > 0.999_999);
    }

    #[test]
    fn invalid_parameters_are_refused() {
        for (params, field) in [
            (
                OneEuroParams {
                    min_cutoff_hz: 0.0,
                    ..OneEuroParams::DEFAULT
                },
                "filter.min_cutoff_hz",
            ),
            (
                OneEuroParams {
                    beta: -1.0,
                    ..OneEuroParams::DEFAULT
                },
                "filter.beta",
            ),
            (
                OneEuroParams {
                    d_cutoff_hz: f64::INFINITY,
                    ..OneEuroParams::DEFAULT
                },
                "filter.d_cutoff_hz",
            ),
        ] {
            assert_eq!(OneEuroScalar::new(params).unwrap_err().field, field);
        }
    }

    #[test]
    fn first_sample_and_ignored_samples() {
        let mut f = OneEuroScalar::new(OneEuroParams::DEFAULT).unwrap();
        assert_eq!(f.value(), None);
        assert_eq!(
            f.update_detailed(10, f64::NAN),
            (None, SampleUse::IgnoredNonFinite)
        );
        assert_eq!(
            f.update_detailed(10, 2.0),
            (Some(2.0), SampleUse::Initialized)
        );
        assert_eq!(f.derivative(), Some(0.0));
        assert_eq!(
            f.update_detailed(10, 5.0),
            (Some(2.0), SampleUse::IgnoredSameTime)
        );
        assert_eq!(
            f.update_detailed(9, 5.0),
            (Some(2.0), SampleUse::IgnoredEarlierTime)
        );
        assert_eq!(
            f.update_detailed(20, f64::INFINITY),
            (Some(2.0), SampleUse::IgnoredNonFinite)
        );
        assert_eq!(f.ignored_samples(), 4);
        let (v, used) = f.update_detailed(1_000_000_010, 3.0);
        assert_eq!(used, SampleUse::Filtered);
        let v = v.unwrap();
        assert!(v > 2.0 && v < 3.0);
        f.reset();
        assert_eq!(f.update(5, 7.0), Some(7.0));
    }

    #[test]
    fn joint_filter_keeps_every_joint() {
        let mut f = JointFilter::new(OneEuroParams::DEFAULT).unwrap();
        let joints: [Vec3; JOINT_COUNT] = std::array::from_fn(|i| Vec3::splat(i as f32));
        assert_eq!(f.update(0, &joints), Some(joints));
        let out = f.update(8_333_333, &joints).unwrap();
        assert_eq!(out, joints);
    }
}
