//! Short and long presses of the auxiliary pedal, counted in steps.
//!
//! Rule of the pedal protocol (section 9.3): with `N = ceil(aux_long_press_ms * tick_rate_hz /
//! 1000)` steps (72 at 600 ms and 120 Hz), a press first observed at step `t0` is **long** when
//! the pedal is still pressed at step `t0 + N`; the long press is reported at that step,
//! without waiting for the release. A press released before (released state observed at a step
//! `t <= t0 + N`) is **short** and is reported at the release step. The contract does not say
//! which side the exact threshold falls on; this crate reads "reaching the threshold" as "still
//! pressed at `t0 + N`" (documented in the README).
//!
//! A press is cancelled (reports nothing) when the peripheral is disconnected or the stop is
//! asserted while it is held; after that, and after start-up, a release must be observed before
//! a new press counts. The clutch is irrelevant.

use starkpel_core::common::Tool;
use starkpel_core::peripheral::PeripheralInputs;

/// What a press of the auxiliary pedal was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuxPress {
    /// Released before the threshold: request the next tool.
    Short,
    /// Held up to the threshold: request arming the active destructive tool.
    Long,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuxState {
    /// A release must be observed before a press counts.
    WaitRelease,
    Released,
    Pressed {
        since: u64,
        long_reported: bool,
    },
}

/// Detector of short and long presses of the auxiliary pedal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuxPressDetector {
    long_ticks: u64,
    state: AuxState,
}

impl AuxPressDetector {
    /// A detector whose long press needs `long_ticks` steps (at least 1).
    #[must_use]
    pub fn new(long_ticks: u64) -> Self {
        Self {
            long_ticks: long_ticks.max(1),
            state: AuxState::WaitRelease,
        }
    }

    /// Steps of the long-press threshold.
    #[must_use]
    pub fn long_ticks(&self) -> u64 {
        self.long_ticks
    }

    /// Forgets any press in progress; a release must be observed again.
    pub fn reset(&mut self) {
        self.state = AuxState::WaitRelease;
    }

    /// Feeds the pedal state observed at `tick` (ticks must not decrease).
    pub fn step(&mut self, tick: u64, inputs: PeripheralInputs) -> Option<AuxPress> {
        if !inputs.connected || inputs.stop_asserted {
            self.state = AuxState::WaitRelease;
            return None;
        }
        match (self.state, inputs.aux_pressed) {
            (AuxState::WaitRelease, false) | (AuxState::Released, false) => {
                self.state = AuxState::Released;
                None
            }
            (AuxState::WaitRelease, true) => None,
            (AuxState::Released, true) => {
                self.state = AuxState::Pressed {
                    since: tick,
                    long_reported: false,
                };
                None
            }
            (
                AuxState::Pressed {
                    since,
                    long_reported,
                },
                true,
            ) => {
                if !long_reported && tick.saturating_sub(since) >= self.long_ticks {
                    self.state = AuxState::Pressed {
                        since,
                        long_reported: true,
                    };
                    return Some(AuxPress::Long);
                }
                None
            }
            (AuxState::Pressed { long_reported, .. }, false) => {
                self.state = AuxState::Released;
                (!long_reported).then_some(AuxPress::Short)
            }
        }
    }
}

/// Steps of a duration at a step rate, rounded up: `ceil(ms * rate_hz / 1000)`.
#[must_use]
pub fn ms_to_ticks(ms: u32, tick_rate_hz: u32) -> u64 {
    (u64::from(ms) * u64::from(tick_rate_hz)).div_ceil(1000)
}

/// The tool after `current` among `enabled`, in the canonical cyclic order (navigate, clip,
/// measure, annotate, retract, resect, incise). `None` when no other tool is enabled.
#[must_use]
pub fn next_tool(current: Tool, enabled: &[Tool]) -> Option<Tool> {
    let all = Tool::ALL;
    let start = all.iter().position(|t| *t == current)?;
    (1..all.len())
        .map(|k| all[(start + k) % all.len()])
        .find(|t| enabled.contains(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(aux: bool) -> PeripheralInputs {
        PeripheralInputs {
            connected: true,
            clutch_pressed: false,
            stop_asserted: false,
            aux_pressed: aux,
        }
    }

    #[test]
    fn threshold_in_steps() {
        assert_eq!(ms_to_ticks(600, 120), 72);
        assert_eq!(ms_to_ticks(601, 120), 73);
        assert_eq!(ms_to_ticks(100, 90), 9);
    }

    #[test]
    fn next_tool_is_cyclic_over_enabled_tools() {
        let enabled = [Tool::Navigate, Tool::Measure, Tool::Incise];
        assert_eq!(next_tool(Tool::Navigate, &enabled), Some(Tool::Measure));
        assert_eq!(next_tool(Tool::Incise, &enabled), Some(Tool::Navigate));
        assert_eq!(next_tool(Tool::Clip, &enabled), Some(Tool::Measure));
        assert_eq!(next_tool(Tool::Navigate, &[Tool::Navigate]), None);
        assert_eq!(next_tool(Tool::Navigate, &[]), None);
    }

    #[test]
    fn held_pedal_at_start_does_not_count() {
        let mut d = AuxPressDetector::new(3);
        for t in 0..10 {
            assert_eq!(d.step(t, inputs(true)), None);
        }
        assert_eq!(d.step(10, inputs(false)), None);
        assert_eq!(d.step(11, inputs(true)), None);
        assert_eq!(d.step(12, inputs(false)), Some(AuxPress::Short));
    }
}
