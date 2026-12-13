//! Reconnection planner: exponential back-off with a cap and deterministic jitter.
//!
//! Pure logic. The jitter comes from a SplitMix64 generator with an injectable seed, so a test
//! (or a fleet operator reproducing a field trace) gets the same sequence of delays for the
//! same seed. Production seeds it from the boot identifier so that a fleet that loses the
//! broker at the same instant does not reconnect in lockstep.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Parameters of the back-off. The defaults are **provisional design values**.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BackoffConfig {
    /// Delay before the first retry.
    pub initial: Duration,
    /// Largest delay.
    pub max: Duration,
    /// Growth factor between consecutive retries (at least 1).
    pub multiplier: f64,
    /// Fraction of the delay that is randomised, in `[0, 1]`: the delay is drawn uniformly from
    /// `[base × (1 − jitter), base]`.
    pub jitter: f64,
}

impl Default for BackoffConfig {
    fn default() -> Self {
        Self {
            initial: Duration::from_secs(1),
            max: Duration::from_secs(60),
            multiplier: 2.0,
            jitter: 0.5,
        }
    }
}

/// SplitMix64: a small, well-known generator with a fixed output for a given seed.
#[derive(Debug, Clone)]
pub struct SplitMix64(u64);

impl SplitMix64 {
    /// A generator with this seed.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// Next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number uniformly distributed in `[0, 1)` (53 random bits).
    pub fn next_unit(&mut self) -> f64 {
        // 2^-53: the 53 high bits fill the mantissa exactly.
        (self.next_u64() >> 11) as f64 * (1.0 / 9_007_199_254_740_992.0)
    }
}

/// Exponential back-off with cap and deterministic jitter.
#[derive(Debug, Clone)]
pub struct Backoff {
    config: BackoffConfig,
    attempt: u32,
    rng: SplitMix64,
}

impl Backoff {
    /// A planner with `config`, jitter seeded with `seed`. Out-of-range parameters are clamped:
    /// `multiplier` to at least 1, `jitter` to `[0, 1]`, `max` to at least `initial`.
    #[must_use]
    pub fn new(config: BackoffConfig, seed: u64) -> Self {
        let mut config = config;
        if !config.multiplier.is_finite() || config.multiplier < 1.0 {
            config.multiplier = 1.0;
        }
        config.jitter = if config.jitter.is_finite() {
            config.jitter.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if config.max < config.initial {
            config.max = config.initial;
        }
        Self {
            config,
            attempt: 0,
            rng: SplitMix64::new(seed),
        }
    }

    /// The (clamped) configuration.
    #[must_use]
    pub fn config(&self) -> &BackoffConfig {
        &self.config
    }

    /// Retries planned since the last [`Backoff::reset`].
    #[must_use]
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// The delay without jitter for retry number `attempt` (0-based): `initial × multiplier^n`,
    /// capped at `max`.
    #[must_use]
    pub fn base_delay(&self, attempt: u32) -> Duration {
        let initial = self.config.initial.as_secs_f64();
        let max = self.config.max.as_secs_f64();
        let exponent = i32::try_from(attempt).unwrap_or(i32::MAX);
        let raw = initial * self.config.multiplier.powi(exponent);
        let secs = if raw.is_finite() { raw.min(max) } else { max };
        // `max` may be as large as `Duration::MAX`, which does not survive the round trip
        // through f64: fall back to the configured cap instead of panicking.
        Duration::try_from_secs_f64(secs.max(0.0)).unwrap_or(self.config.max)
    }

    /// The delay before the next retry; advances the attempt counter.
    pub fn next_delay(&mut self) -> Duration {
        let base = self.base_delay(self.attempt).as_secs_f64();
        self.attempt = self.attempt.saturating_add(1);
        let factor = 1.0 - self.config.jitter * self.rng.next_unit();
        Duration::try_from_secs_f64((base * factor).max(0.0)).unwrap_or(self.config.max)
    }

    /// Back to the initial delay (after a successful connection). The generator is not reset,
    /// so two outages do not produce the same delays.
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huge_limits_do_not_panic() {
        let mut b = Backoff::new(
            BackoffConfig {
                initial: Duration::MAX,
                max: Duration::MAX,
                multiplier: f64::MAX,
                jitter: 0.0,
            },
            1,
        );
        for _ in 0..3 {
            assert!(b.next_delay() > Duration::from_secs(1 << 40));
        }
    }

    fn config() -> BackoffConfig {
        BackoffConfig {
            initial: Duration::from_millis(100),
            max: Duration::from_secs(5),
            multiplier: 2.0,
            jitter: 0.5,
        }
    }

    #[test]
    fn splitmix_matches_its_reference_output() {
        // First outputs of SplitMix64 seeded with 0, as published with the algorithm.
        let mut rng = SplitMix64::new(0);
        assert_eq!(rng.next_u64(), 0xE220_A839_7B1D_CDAF);
        assert_eq!(rng.next_u64(), 0x6E78_9E6A_A1B9_65F4);
        assert_eq!(rng.next_u64(), 0x06C4_5D18_8009_454F);
    }

    #[test]
    fn base_delay_grows_exponentially_and_is_capped() {
        let b = Backoff::new(config(), 1);
        let expected_ms = [100, 200, 400, 800, 1600, 3200, 5000, 5000];
        for (attempt, ms) in expected_ms.iter().enumerate() {
            assert_eq!(
                b.base_delay(attempt as u32),
                Duration::from_millis(*ms),
                "attempt {attempt}"
            );
        }
        assert_eq!(b.base_delay(u32::MAX), Duration::from_secs(5));
    }

    #[test]
    fn jittered_delay_stays_inside_its_band() {
        let mut b = Backoff::new(config(), 42);
        for attempt in 0..200u32 {
            let base = b.base_delay(attempt);
            let d = b.next_delay();
            assert!(d <= base, "attempt {attempt}: {d:?} > {base:?}");
            assert!(
                d >= base.mul_f64(0.5) - Duration::from_nanos(1),
                "attempt {attempt}: {d:?} below half of {base:?}"
            );
        }
    }

    #[test]
    fn same_seed_gives_same_sequence_and_other_seed_differs() {
        let run = |seed| {
            let mut b = Backoff::new(config(), seed);
            (0..20).map(|_| b.next_delay()).collect::<Vec<_>>()
        };
        assert_eq!(run(7), run(7));
        assert_ne!(run(7), run(8));
    }

    #[test]
    fn reset_restarts_the_exponent() {
        let mut b = Backoff::new(config(), 3);
        for _ in 0..10 {
            b.next_delay();
        }
        assert_eq!(b.attempt(), 10);
        b.reset();
        assert_eq!(b.attempt(), 0);
        assert!(b.next_delay() <= Duration::from_millis(100));
    }

    #[test]
    fn zero_jitter_is_exact_and_bad_parameters_are_clamped() {
        let mut b = Backoff::new(
            BackoffConfig {
                jitter: 0.0,
                ..config()
            },
            9,
        );
        assert_eq!(b.next_delay(), Duration::from_millis(100));
        assert_eq!(b.next_delay(), Duration::from_millis(200));
        let odd = Backoff::new(
            BackoffConfig {
                initial: Duration::from_secs(2),
                max: Duration::from_secs(1),
                multiplier: f64::NAN,
                jitter: 7.0,
            },
            0,
        );
        assert_eq!(odd.config().max, Duration::from_secs(2));
        assert_eq!(odd.config().multiplier, 1.0);
        assert_eq!(odd.config().jitter, 1.0);
    }
}
