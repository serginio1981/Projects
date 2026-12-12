//! 1€ filter: step response, noise reduction, irregular and degenerate intervals, agreement
//! with an independent reference implementation, and lag with the two candidate `beta`.

mod common;

use common::gaussian;
use glam::DVec3;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use starkpel_gesture::filter::SampleUse;
use starkpel_gesture::{OneEuroParams, OneEuroScalar, OneEuroVector};

const DT_NS: u64 = 8_333_333;

/// Independent transcription of the 1€ filter (Casiez, Roussel and Vogel, CHI 2012):
/// `alpha = 1 / (1 + tau / Te)`, `tau = 1 / (2 pi fc)`, derivative of the raw signal against
/// the previous filtered value, low-passed at `dcutoff`.
struct Reference {
    min_cutoff: f64,
    beta: f64,
    d_cutoff: f64,
    prev: Option<(f64, f64, f64)>,
}

impl Reference {
    fn new(p: OneEuroParams) -> Self {
        Self {
            min_cutoff: p.min_cutoff_hz,
            beta: p.beta,
            d_cutoff: p.d_cutoff_hz,
            prev: None,
        }
    }

    fn alpha(te: f64, cutoff: f64) -> f64 {
        let tau = 1.0 / (2.0 * std::f64::consts::PI * cutoff);
        1.0 / (1.0 + tau / te)
    }

    fn filter(&mut self, t_s: f64, x: f64) -> f64 {
        match self.prev {
            None => {
                self.prev = Some((t_s, x, 0.0));
                x
            }
            Some((t_prev, x_prev, dx_prev)) => {
                let te = t_s - t_prev;
                let dx = (x - x_prev) / te;
                let a_d = Self::alpha(te, self.d_cutoff);
                let edx = a_d * dx + (1.0 - a_d) * dx_prev;
                let cutoff = self.min_cutoff + self.beta * edx.abs();
                let a = Self::alpha(te, cutoff);
                let y = a * x + (1.0 - a) * x_prev;
                self.prev = Some((t_s, y, edx));
                y
            }
        }
    }
}

fn variance(v: &[f64]) -> f64 {
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / v.len() as f64
}

#[test]
fn step_response_converges_without_overshoot() {
    let mut f = OneEuroScalar::new(OneEuroParams::DEFAULT).unwrap();
    let mut t = 0;
    for _ in 0..60 {
        t += DT_NS;
        assert_eq!(f.update(t, 0.0), Some(0.0));
    }
    let mut last = 0.0;
    let mut reached_90 = None;
    for k in 0..600 {
        t += DT_NS;
        let y = f.update(t, 0.1).unwrap();
        assert!(y >= last - 1e-15, "monotonic");
        assert!(y <= 0.1 + 1e-12, "no overshoot");
        if reached_90.is_none() && y >= 0.09 {
            reached_90 = Some(k + 1);
        }
        last = y;
    }
    assert!((last - 0.1).abs() < 1e-6, "converged: {last}");
    // A 10 cm step is fast movement: beta raises the cutoff and the 90 % is reached in a few
    // ticks, much earlier than with the 1 Hz minimum cutoff alone (about 44 ticks).
    let ticks = reached_90.unwrap();
    assert!(ticks <= 12, "90 % after {ticks} ticks");
}

#[test]
fn constant_with_seeded_noise_is_smoothed_and_unbiased() {
    let mut rng = ChaCha8Rng::seed_from_u64(7);
    let mut f = OneEuroVector::new(OneEuroParams::DEFAULT).unwrap();
    let truth = DVec3::new(0.1, 0.25, -0.3);
    let sigma = 0.001;
    let mut raw = Vec::new();
    let mut out = Vec::new();
    for k in 1..=2400u64 {
        let noise = DVec3::new(
            f64::from(gaussian(&mut rng)),
            f64::from(gaussian(&mut rng)),
            f64::from(gaussian(&mut rng)),
        ) * sigma;
        let y = f.update(k * DT_NS, truth + noise).unwrap();
        if k > 240 {
            raw.push(noise.x);
            out.push(y.x - truth.x);
        }
    }
    let ratio = variance(&out) / variance(&raw);
    assert!(ratio < 0.1, "variance ratio {ratio}");
    let bias = out.iter().sum::<f64>() / out.len() as f64;
    assert!(bias.abs() < 2e-4, "bias {bias}");
}

#[test]
fn irregular_intervals_match_reference_and_stay_finite() {
    let mut rng = ChaCha8Rng::seed_from_u64(11);
    for params in [
        OneEuroParams::DEFAULT,
        OneEuroParams {
            min_cutoff_hz: 0.5,
            beta: 0.05,
            d_cutoff_hz: 2.0,
        },
        OneEuroParams {
            min_cutoff_hz: 3.0,
            beta: 100.0,
            d_cutoff_hz: 0.5,
        },
    ] {
        let mut f = OneEuroScalar::new(params).unwrap();
        let mut r = Reference::new(params);
        let mut t: u64 = 1_000_000_000;
        for k in 0..3000 {
            t += rng.gen_range(1_000_000..40_000_000);
            let x = (k as f64 * 0.02).sin() * 0.2 + f64::from(gaussian(&mut rng)) * 0.002;
            let y = f.update(t, x).unwrap();
            let y_ref = r.filter(t as f64 * 1e-9, x);
            assert!(y.is_finite());
            assert!((y - y_ref).abs() < 1e-9, "k {k}: {y} vs {y_ref}");
        }
    }
}

#[test]
fn zero_and_negative_intervals_are_ignored() {
    let mut f = OneEuroScalar::new(OneEuroParams::DEFAULT).unwrap();
    assert_eq!(
        f.update_detailed(100, 1.0),
        (Some(1.0), SampleUse::Initialized)
    );
    let (y, used) = f.update_detailed(100 + DT_NS, 2.0);
    assert_eq!(used, SampleUse::Filtered);
    let y = y.unwrap();
    assert_eq!(
        f.update_detailed(100 + DT_NS, 50.0),
        (Some(y), SampleUse::IgnoredSameTime)
    );
    assert_eq!(
        f.update_detailed(100, -50.0),
        (Some(y), SampleUse::IgnoredEarlierTime)
    );
    assert_eq!(
        f.update_detailed(100 + 2 * DT_NS, f64::NAN),
        (Some(y), SampleUse::IgnoredNonFinite)
    );
    assert_eq!(f.ignored_samples(), 3);
    // One nanosecond later is a valid (tiny) interval: finite and between the two values.
    let z = f.update(100 + DT_NS + 1, 3.0).unwrap();
    assert!(z.is_finite() && z >= y && z <= 3.0);
    assert!(f.derivative().unwrap().is_finite());
}

/// Steady-state lag of a constant-velocity ramp, metres.
fn ramp_lag(beta: f64, speed_m_s: f64) -> f64 {
    let params = OneEuroParams {
        beta,
        ..OneEuroParams::DEFAULT
    };
    let mut f = OneEuroScalar::new(params).unwrap();
    let mut lag = 0.0;
    for k in 1..=1200u64 {
        let t = k * DT_NS;
        let x = speed_m_s * t as f64 * 1e-9;
        lag = x - f.update(t, x).unwrap();
    }
    lag
}

#[test]
fn lag_of_the_beta_values() {
    let mut lines = Vec::new();
    for speed in [0.05, 0.1, 0.5] {
        let doc = ramp_lag(0.05, speed);
        let crate_default = ramp_lag(OneEuroParams::DEFAULT.beta, speed);
        lines.push(format!(
            "speed {speed} m/s: lag beta=0.05 {:.1} mm, beta=10 {:.1} mm",
            doc * 1e3,
            crate_default * 1e3
        ));
        assert!(crate_default > 0.0 && crate_default < doc);
    }
    // The ratio grows with speed: the point of beta.
    assert!(ramp_lag(10.0, 0.5) < ramp_lag(0.05, 0.5) / 4.0);
    eprintln!("{}", lines.join("\n"));
}
