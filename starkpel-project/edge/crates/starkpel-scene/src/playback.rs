//! 4D playback of the recorded cycle (`specs/case-bundle.md`, section 3;
//! `specs/coordinate-frames.md`, section 7).
//!
//! The state is the **phase position** of the contracts (`playback.phase`): a number in
//! `[0, phase_count)` whose integer part is the phase shown and whose fraction is the linear
//! blend towards the next phase, cyclically. The cycle fraction in `[0, 1)` is that position
//! divided by `phase_count`. Recorded phases are kept exactly: seeking to an integer position
//! reproduces the positions of that phase bit for bit.
//!
//! The player advances by fixed steps (one per simulation tick); it never reads a clock.

use glam::Vec3;
use starkpel_core::ws::PlaybackState;
use starkpel_core::{ContractError, Validate};
use thiserror::Error;

use crate::case::SurfaceData;

/// Largest speed factor magnitude: the upper bound of `playback.speed` in the contracts.
pub const MAX_SPEED: f64 = 4.0;

/// Largest fixed step rate accepted (the bound of `hello.tick_rate_hz`).
pub const MAX_TICK_RATE_HZ: u32 = 1000;

/// Errors of playback and interpolation.
#[derive(Debug, Clone, Copy, PartialEq, Error)]
pub enum PlaybackError {
    /// The phase position is NaN or infinite.
    #[error("phase position must be finite")]
    NonFinitePhase,
    /// A phase position outside `[0, phase_count)` where the contract asks for one inside
    /// (the `playback` command answers `out_of_range`).
    #[error("phase {phase} is outside [0, {phase_count})")]
    PhaseOutOfRange {
        /// Requested position.
        phase: f64,
        /// Number of phases.
        phase_count: u16,
    },
    /// The speed factor is not finite or its magnitude exceeds [`MAX_SPEED`].
    #[error("speed {0} must be finite and within [-4, 4]")]
    SpeedOutOfRange(f64),
    /// The output buffer does not have one point per vertex.
    #[error("output has {actual} points; the surface has {expected}")]
    OutputLength {
        /// Vertices of the surface.
        expected: usize,
        /// Length of the buffer given.
        actual: usize,
    },
    /// The positions do not hold `phase_count * vertex_count` points, or `phase_count` is 0.
    #[error("positions do not match the phase and vertex counts")]
    ShapeMismatch,
    /// `phase_count` is 0, `cycle_duration_ms` is 0, or the tick rate is not 1..=1000.
    #[error("invalid cycle or tick rate")]
    InvalidTiming,
}

/// Reduces a finite phase position modulo `phase_count` into `[0, phase_count)`.
fn wrap_phase(phase: f64, phase_count: usize) -> f64 {
    let n = phase_count as f64;
    let r = phase.rem_euclid(n);
    // `rem_euclid` of a tiny negative number rounds up to `n`, which is the same position as 0.
    if r >= n {
        0.0
    } else {
        r
    }
}

/// Linear interpolation between recorded phases, cyclically (`specs/case-bundle.md`,
/// section 3). `positions` holds `phase_count * vertex_count` points, phase by phase. `phase`
/// is any finite number; it is reduced modulo `phase_count`. A position with no fraction
/// copies that phase exactly. Writes `vertex_count` points into `out`; nothing is allocated.
pub fn interpolate_phase(
    positions: &[Vec3],
    phase_count: usize,
    vertex_count: usize,
    phase: f64,
    out: &mut [Vec3],
) -> Result<(), PlaybackError> {
    if phase_count == 0 || phase_count.checked_mul(vertex_count) != Some(positions.len()) {
        return Err(PlaybackError::ShapeMismatch);
    }
    if out.len() != vertex_count {
        return Err(PlaybackError::OutputLength {
            expected: vertex_count,
            actual: out.len(),
        });
    }
    if !phase.is_finite() {
        return Err(PlaybackError::NonFinitePhase);
    }
    let p = wrap_phase(phase, phase_count);
    // `p` is in [0, phase_count), so the floor is a valid phase index.
    let i = (p.floor() as usize).min(phase_count - 1);
    let w = p - i as f64;
    let a = &positions[i * vertex_count..(i + 1) * vertex_count];
    if w == 0.0 {
        out.copy_from_slice(a);
        return Ok(());
    }
    let j = (i + 1) % phase_count;
    let b = &positions[j * vertex_count..(j + 1) * vertex_count];
    // In binary64 from the binary32 inputs (the difference is exact), rounded once at the end.
    for ((o, pa), pb) in out.iter_mut().zip(a).zip(b) {
        let pa = pa.as_dvec3();
        *o = (pa + (pb.as_dvec3() - pa) * w).as_vec3();
    }
    Ok(())
}

/// Playback of the recorded cycle, advanced by fixed steps.
#[derive(Debug, Clone, PartialEq)]
pub struct CyclePlayer {
    phase_count: u16,
    cycle_duration_ms: u32,
    tick_rate_hz: u32,
    phase: f64,
    speed: f64,
    playing: bool,
}

impl CyclePlayer {
    /// A player at phase 0, speed 1, playing (the state of `reset all` in
    /// `specs/ws-protocol.md`). `cycle_duration_ms` is ignored when `phase_count` is 1.
    pub fn new(
        phase_count: u16,
        cycle_duration_ms: u32,
        tick_rate_hz: u32,
    ) -> Result<Self, PlaybackError> {
        if phase_count == 0
            || cycle_duration_ms == 0
            || tick_rate_hz == 0
            || tick_rate_hz > MAX_TICK_RATE_HZ
        {
            return Err(PlaybackError::InvalidTiming);
        }
        Ok(Self {
            phase_count,
            cycle_duration_ms,
            tick_rate_hz,
            phase: 0.0,
            speed: 1.0,
            playing: true,
        })
    }

    /// A player for the cycle of a loaded case.
    pub fn for_case(case: &crate::CaseData, tick_rate_hz: u32) -> Result<Self, PlaybackError> {
        let cycle = &case.manifest().anatomy.cycle;
        Self::new(cycle.phase_count, cycle.cycle_duration_ms, tick_rate_hz)
    }

    /// Number of recorded phases.
    #[must_use]
    pub fn phase_count(&self) -> u16 {
        self.phase_count
    }

    /// A static case (one phase): playback never advances.
    #[must_use]
    pub fn is_static(&self) -> bool {
        self.phase_count == 1
    }

    /// Phase position in `[0, phase_count)` (`playback.phase`).
    #[must_use]
    pub fn phase(&self) -> f64 {
        self.phase
    }

    /// Position in the cycle as a fraction in `[0, 1)`.
    #[must_use]
    pub fn cycle_fraction(&self) -> f64 {
        let f = self.phase / f64::from(self.phase_count);
        if f >= 1.0 {
            0.0
        } else {
            f
        }
    }

    /// Whether the position is exactly a recorded phase (no interpolation). RC-44 asks the
    /// interface to say whether a measurement was taken on a recorded or interpolated phase.
    #[must_use]
    pub fn on_recorded_phase(&self) -> bool {
        self.phase.fract() == 0.0
    }

    /// Speed factor (1 = real time; negative plays backwards).
    #[must_use]
    pub fn speed(&self) -> f64 {
        self.speed
    }

    /// Whether the cycle advances with [`Self::tick`].
    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// Starts or stops advancing.
    pub fn set_playing(&mut self, playing: bool) {
        self.playing = playing;
    }

    /// Sets the speed factor. Any finite value in `[-4, 4]` is accepted, zero and negative
    /// included; the WebSocket contract only carries `[0.05, 4]` (see
    /// [`Self::playback_state`]).
    pub fn set_speed(&mut self, speed: f64) -> Result<(), PlaybackError> {
        if !speed.is_finite() || speed.abs() > MAX_SPEED {
            return Err(PlaybackError::SpeedOutOfRange(speed));
        }
        self.speed = speed;
        Ok(())
    }

    /// Goes to a phase position in `[0, phase_count)`, as the `playback` command does; outside
    /// that range it is `out_of_range` and nothing changes.
    pub fn seek_phase(&mut self, phase: f64) -> Result<(), PlaybackError> {
        if !phase.is_finite() {
            return Err(PlaybackError::NonFinitePhase);
        }
        if phase < 0.0 || phase >= f64::from(self.phase_count) {
            return Err(PlaybackError::PhaseOutOfRange {
                phase,
                phase_count: self.phase_count,
            });
        }
        // `-0.0` is position 0.
        self.phase = phase + 0.0;
        Ok(())
    }

    /// Goes to a cycle fraction; any finite value, taken modulo 1 (fraction 1 is fraction 0).
    pub fn seek_fraction(&mut self, fraction: f64) -> Result<(), PlaybackError> {
        if !fraction.is_finite() {
            return Err(PlaybackError::NonFinitePhase);
        }
        let n = usize::from(self.phase_count);
        self.phase = wrap_phase(fraction.rem_euclid(1.0) * n as f64, n);
        Ok(())
    }

    /// Phase positions advanced by one fixed step at the current speed:
    /// `speed × phase_count × 1000 / (cycle_duration_ms × tick_rate_hz)`. Zero for a static
    /// case.
    #[must_use]
    pub fn phase_per_tick(&self) -> f64 {
        if self.is_static() {
            return 0.0;
        }
        self.speed * f64::from(self.phase_count) * 1000.0
            / (f64::from(self.cycle_duration_ms) * f64::from(self.tick_rate_hz))
    }

    /// One fixed step: advances when playing and the case is not static.
    pub fn tick(&mut self) {
        if !self.playing || self.is_static() {
            return;
        }
        let next = self.phase + self.phase_per_tick();
        self.phase = wrap_phase(next, usize::from(self.phase_count)) + 0.0;
    }

    /// `ticks` fixed steps, one after the other (the same result as calling [`Self::tick`]
    /// that many times, which replay needs). Linear in `ticks`.
    pub fn advance_ticks(&mut self, ticks: u64) {
        if !self.playing || self.is_static() {
            return;
        }
        for _ in 0..ticks {
            self.tick();
        }
    }

    /// Positions of `surface` at the current phase position (no allocation).
    pub fn current_surface(
        &self,
        surface: &SurfaceData,
        out: &mut [Vec3],
    ) -> Result<(), PlaybackError> {
        surface.surface_at(self.phase, out)
    }

    /// Back to phase 0, speed 1, playing (`reset all`).
    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.speed = 1.0;
        self.playing = true;
    }

    /// `scene_state.playback`, checked against its contract: a speed outside `[0.05, 4]`
    /// (zero, negative) cannot be carried and is reported as an error.
    pub fn playback_state(&self) -> Result<PlaybackState, ContractError> {
        let state = PlaybackState {
            playing: self.playing,
            phase: self.phase,
            speed: self.speed,
            phase_count: u32::from(self.phase_count),
        };
        state.validate().map_err(|e| e.at("playback"))?;
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_keeps_positions_in_range() {
        assert_eq!(wrap_phase(3.0, 3), 0.0);
        assert_eq!(wrap_phase(-1.0, 3), 2.0);
        assert_eq!(wrap_phase(7.5, 3), 1.5);
        assert_eq!(wrap_phase(-1e-300, 3), 0.0);
        assert!(wrap_phase(-1e-9, 3) < 3.0);
        assert!(wrap_phase(1e300, 7) < 7.0);
    }

    #[test]
    fn invalid_timing_is_refused() {
        assert_eq!(
            CyclePlayer::new(0, 1000, 120),
            Err(PlaybackError::InvalidTiming)
        );
        assert_eq!(
            CyclePlayer::new(2, 0, 120),
            Err(PlaybackError::InvalidTiming)
        );
        assert_eq!(
            CyclePlayer::new(2, 1000, 0),
            Err(PlaybackError::InvalidTiming)
        );
        assert_eq!(
            CyclePlayer::new(2, 1000, 1001),
            Err(PlaybackError::InvalidTiming)
        );
    }

    #[test]
    fn interpolation_checks_its_buffers() {
        let pos = vec![Vec3::ZERO, Vec3::X];
        let mut out = [Vec3::ZERO; 1];
        assert_eq!(
            interpolate_phase(&pos, 2, 2, 0.0, &mut out),
            Err(PlaybackError::ShapeMismatch)
        );
        assert_eq!(
            interpolate_phase(&pos, 0, 1, 0.0, &mut out),
            Err(PlaybackError::ShapeMismatch)
        );
        let mut two = [Vec3::ZERO; 2];
        assert_eq!(
            interpolate_phase(&pos, 2, 1, 0.0, &mut two),
            Err(PlaybackError::OutputLength {
                expected: 1,
                actual: 2
            })
        );
        assert_eq!(
            interpolate_phase(&pos, 2, 1, f64::NAN, &mut out),
            Err(PlaybackError::NonFinitePhase)
        );
        interpolate_phase(&pos, 2, 1, 0.25, &mut out).unwrap();
        assert_eq!(out[0], Vec3::new(0.25, 0.0, 0.0));
        // Cyclic: between the last phase and the first.
        interpolate_phase(&pos, 2, 1, 1.75, &mut out).unwrap();
        assert_eq!(out[0], Vec3::new(0.25, 0.0, 0.0));
        // Empty surfaces are allowed by the contract (no vertex).
        interpolate_phase(&[], 3, 0, 1.5, &mut []).unwrap();
    }
}
