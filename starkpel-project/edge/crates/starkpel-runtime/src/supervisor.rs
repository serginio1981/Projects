//! Safety supervisor: the set of active conditions and the state they decide
//! (`contracts/specs/ws-protocol.md`, section 6), plus the latency governor that degrades and
//! restores the simulation quality (`docs/07-borde-tiempo-real.md`, section 4).
//!
//! With a session the state is a **function** of the active conditions, with precedence
//! `fault` > `stopped` > `paused` > `degraded` > `active`. Without a session it is `idle` or
//! `ready`, unless a fault condition is active.

use starkpel_core::common::{Quality, SupervisorReason, SupervisorState};
use starkpel_gesture::ActionEndReason;

use crate::config::DegradePolicyConfig;
use crate::inputs::LatencyObservation;

/// Which conditions are active. Each field is one `common.supervisor_reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Conditions {
    /// No case is loaded.
    pub no_case_loaded: bool,
    /// No session permit for the loaded case.
    pub no_session_permit: bool,
    /// Unclassified internal error.
    pub internal_error: bool,
    /// The simulation diverged.
    pub sim_unstable: bool,
    /// The loaded bundle or the session log stopped being trustworthy.
    pub integrity_incident: bool,
    /// The stop is asserted (peripheral connected).
    pub stop_asserted: bool,
    /// The peripheral is lost.
    pub peripheral_lost: bool,
    /// Tracking of an acting hand was lost, or no hand is tracked with the clutch pressed.
    pub tracking_lost: bool,
    /// Open palm with the clutch pressed (latched until the clutch is released).
    pub user_request: bool,
    /// An operator handover was just applied (latched until the clutch is released).
    pub operator_handover: bool,
    /// The quality is below the configured one because of the latency budget.
    pub latency_budget_exceeded: bool,
}

impl Conditions {
    /// The active reasons, in the order of `SupervisorReason::ALL` (stable, no duplicates).
    #[must_use]
    pub fn reasons(&self) -> Vec<SupervisorReason> {
        SupervisorReason::ALL
            .iter()
            .copied()
            .filter(|r| self.has(*r))
            .collect()
    }

    /// Whether one condition is active.
    #[must_use]
    pub fn has(&self, reason: SupervisorReason) -> bool {
        use SupervisorReason as R;
        match reason {
            R::NoCaseLoaded => self.no_case_loaded,
            R::NoSessionPermit => self.no_session_permit,
            R::InternalError => self.internal_error,
            R::SimUnstable => self.sim_unstable,
            R::IntegrityIncident => self.integrity_incident,
            R::StopAsserted => self.stop_asserted,
            R::PeripheralLost => self.peripheral_lost,
            R::TrackingLost => self.tracking_lost,
            R::UserRequest => self.user_request,
            R::OperatorHandover => self.operator_handover,
            R::LatencyBudgetExceeded => self.latency_budget_exceeded,
        }
    }

    /// A fault condition is active.
    #[must_use]
    pub const fn fault(&self) -> bool {
        self.internal_error || self.sim_unstable || self.integrity_incident
    }

    /// Clears the conditions that only make sense during a session.
    #[must_use]
    pub const fn without_session_conditions(mut self) -> Self {
        self.tracking_lost = false;
        self.user_request = false;
        self.operator_handover = false;
        self.latency_budget_exceeded = false;
        self
    }
}

/// The state the conditions decide.
#[must_use]
pub fn state_for(conditions: &Conditions, session_active: bool) -> SupervisorState {
    if conditions.fault() {
        return SupervisorState::Fault;
    }
    if !session_active {
        return if conditions.no_case_loaded || conditions.no_session_permit {
            SupervisorState::Idle
        } else {
            SupervisorState::Ready
        };
    }
    if conditions.stop_asserted || conditions.peripheral_lost {
        SupervisorState::Stopped
    } else if conditions.tracking_lost || conditions.user_request || conditions.operator_handover {
        SupervisorState::Paused
    } else if conditions.latency_budget_exceeded {
        SupervisorState::Degraded
    } else {
        SupervisorState::Active
    }
}

/// The `reasons` to publish with `state`: every active condition, except that an `active`
/// state publishes none. The contract requires `active` to have no reasons, but also allows
/// `no_session_permit` during a session (permit expired or revoked, the session goes on); the
/// two only meet in `active`, and there the empty list wins (reported as a contract issue).
#[must_use]
pub fn reasons_for(conditions: &Conditions, state: SupervisorState) -> Vec<SupervisorReason> {
    if state == SupervisorState::Active {
        Vec::new()
    } else {
        conditions.reasons()
    }
}

/// Whether gestures may act in this state (`active` or `degraded`).
#[must_use]
pub const fn allows_interaction(state: SupervisorState) -> bool {
    matches!(state, SupervisorState::Active | SupervisorState::Degraded)
}

/// Whether the simulation and the playback advance in this state (`stopped` and `fault`
/// freeze them; `paused` does not).
#[must_use]
pub const fn advances(state: SupervisorState) -> bool {
    !matches!(state, SupervisorState::Stopped | SupervisorState::Fault)
}

/// Why the gesture engine ended its actions when the supervisor leaves `active`/`degraded`.
#[must_use]
pub const fn end_reason_for(conditions: &Conditions) -> ActionEndReason {
    if conditions.peripheral_lost {
        ActionEndReason::PeripheralLost
    } else if conditions.stop_asserted {
        ActionEndReason::StopAsserted
    } else if conditions.tracking_lost {
        ActionEndReason::TrackingLost
    } else if conditions.user_request {
        ActionEndReason::UserHalt
    } else {
        ActionEndReason::GateClosed
    }
}

/// One quality step lower, if any.
#[must_use]
pub const fn lower(q: Quality) -> Option<Quality> {
    match q {
        Quality::High => Some(Quality::Medium),
        Quality::Medium => Some(Quality::Low),
        Quality::Low => None,
    }
}

/// One quality step higher, if any.
#[must_use]
pub const fn higher(q: Quality) -> Option<Quality> {
    match q {
        Quality::Low => Some(Quality::Medium),
        Quality::Medium => Some(Quality::High),
        Quality::High => None,
    }
}

/// Substeps of a contract quality (`low` 4, `medium` 8, `high` 16).
#[must_use]
pub const fn substeps(q: Quality) -> u32 {
    to_sim_quality(q).substeps()
}

/// The simulation crate's quality for a contract quality.
#[must_use]
pub const fn to_sim_quality(q: Quality) -> starkpel_sim::Quality {
    match q {
        Quality::Low => starkpel_sim::Quality::Low,
        Quality::Medium => starkpel_sim::Quality::Medium,
        Quality::High => starkpel_sim::Quality::High,
    }
}

/// A quality change decided by the governor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GovernorDecision {
    /// Lower one level (`sim_config` cause `latency_degrade`).
    Degrade(Quality),
    /// Raise one level (`sim_config` cause `latency_restore`).
    Restore(Quality),
}

/// Latency governor. It counts in ticks and reads the measurements as data, so its decisions
/// are deterministic for a given input sequence; they are recorded as `sim_config` and a replay
/// applies the records instead of recomputing them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Governor {
    enabled: bool,
    runtime_limit_us: u64,
    compute_limit_us: u64,
    over_limit_count: u32,
    min_change_ticks: u64,
    recovery_hold_ticks: u64,
    recovery_below_us: u64,
    last_change_tick: Option<u64>,
    healthy_since: Option<u64>,
}

impl Governor {
    /// A governor for the policy; `runtime_limit_us` is the runtime p95 target and the
    /// durations in milliseconds are converted with `ms_to_ticks`.
    #[must_use]
    pub fn new(
        policy: &DegradePolicyConfig,
        runtime_limit_us: u64,
        ms_to_ticks: impl Fn(u64) -> u64,
    ) -> Self {
        Self {
            enabled: policy.enabled,
            runtime_limit_us,
            compute_limit_us: policy.tick_compute_p95_limit_us,
            over_limit_count: policy.tick_compute_over_limit_count,
            min_change_ticks: ms_to_ticks(u64::from(policy.min_change_interval_ms)),
            recovery_hold_ticks: ms_to_ticks(u64::from(policy.recovery_hold_ms)),
            recovery_below_us: policy.recovery_tick_p95_below_us,
            last_change_tick: None,
            healthy_since: None,
        }
    }

    /// Turns the governor on or off (off during a replay).
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.reset();
    }

    /// Forgets the history (new session, configured quality changed).
    pub fn reset(&mut self) {
        self.last_change_tick = None;
        self.healthy_since = None;
    }

    /// Whether the observation breaks the budget (criterion A or B).
    #[must_use]
    pub fn violation(&self, obs: &LatencyObservation) -> bool {
        let a = obs
            .runtime_p95_us
            .is_some_and(|p| p > self.runtime_limit_us);
        let b = obs
            .tick_compute_p95_us
            .is_some_and(|p| p > self.compute_limit_us)
            || obs.tick_compute_over_limit >= self.over_limit_count;
        a || b
    }

    /// Decides for this tick. `current` and `configured` are the qualities in force;
    /// `grabbing` is true while a tissue grab is active (no restore then).
    pub fn decide(
        &mut self,
        tick: u64,
        obs: Option<&LatencyObservation>,
        current: Quality,
        configured: Quality,
        grabbing: bool,
    ) -> Option<GovernorDecision> {
        if !self.enabled {
            return None;
        }
        let obs = obs?;
        let can_change = self
            .last_change_tick
            .is_none_or(|t| tick.saturating_sub(t) >= self.min_change_ticks);
        if self.violation(obs) {
            self.healthy_since = None;
            if can_change {
                if let Some(q) = lower(current) {
                    self.last_change_tick = Some(tick);
                    return Some(GovernorDecision::Degrade(q));
                }
            }
            return None;
        }
        if rank(current) >= rank(configured) {
            self.healthy_since = None;
            return None;
        }
        let healthy = !grabbing
            && obs
                .tick_compute_p95_us
                .is_some_and(|p| p < self.recovery_below_us);
        if !healthy {
            self.healthy_since = None;
            return None;
        }
        let since = *self.healthy_since.get_or_insert(tick);
        if tick.saturating_sub(since) >= self.recovery_hold_ticks && can_change {
            if let Some(q) = higher(current) {
                self.last_change_tick = Some(tick);
                self.healthy_since = None;
                return Some(GovernorDecision::Restore(q));
            }
        }
        None
    }
}

/// Order of the qualities (`low` < `medium` < `high`).
#[must_use]
pub const fn rank(q: Quality) -> u8 {
    match q {
        Quality::Low => 0,
        Quality::Medium => 1,
        Quality::High => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use starkpel_core::ws::SupervisorStatus;
    use starkpel_core::Validate;

    fn all_condition_sets() -> impl Iterator<Item = Conditions> {
        (0u32..(1 << 11)).map(|bits| {
            let b = |i: u32| bits & (1 << i) != 0;
            Conditions {
                no_case_loaded: b(0),
                no_session_permit: b(1),
                internal_error: b(2),
                sim_unstable: b(3),
                integrity_incident: b(4),
                stop_asserted: b(5),
                peripheral_lost: b(6),
                tracking_lost: b(7),
                user_request: b(8),
                operator_handover: b(9),
                latency_budget_exceeded: b(10),
            }
        })
    }

    /// Every combination of conditions, with and without a session, gives a state whose
    /// `(state, reasons, interaction_enabled)` satisfies the contract relation, and the
    /// precedence `fault` > `stopped` > `paused` > `degraded` > `active` holds.
    #[test]
    fn every_condition_set_gives_a_contract_valid_state() {
        for c in all_condition_sets() {
            for session in [false, true] {
                // A session cannot be active without a case.
                if session && c.no_case_loaded {
                    continue;
                }
                let c = if session {
                    c
                } else {
                    c.without_session_conditions()
                };
                let state = state_for(&c, session);
                let status = SupervisorStatus {
                    state,
                    reasons: reasons_for(&c, state),
                    quality: Quality::Medium,
                    configured_quality: Quality::Medium,
                    interaction_enabled: session && allows_interaction(state),
                };
                assert!(
                    status.validate().is_ok(),
                    "{c:?} session={session}: {status:?}"
                );
                let expected = if c.fault() {
                    SupervisorState::Fault
                } else if !session {
                    if c.no_case_loaded || c.no_session_permit {
                        SupervisorState::Idle
                    } else {
                        SupervisorState::Ready
                    }
                } else if c.stop_asserted || c.peripheral_lost {
                    SupervisorState::Stopped
                } else if c.tracking_lost || c.user_request || c.operator_handover {
                    SupervisorState::Paused
                } else if c.latency_budget_exceeded {
                    SupervisorState::Degraded
                } else {
                    SupervisorState::Active
                };
                assert_eq!(state, expected);
            }
        }
    }

    #[test]
    fn stop_without_session_is_listed_but_does_not_change_idle_or_ready() {
        let c = Conditions {
            stop_asserted: true,
            ..Conditions::default()
        };
        assert_eq!(state_for(&c, false), SupervisorState::Ready);
        assert_eq!(c.reasons(), vec![SupervisorReason::StopAsserted]);
    }

    fn policy() -> DegradePolicyConfig {
        DegradePolicyConfig::default()
    }

    fn obs(runtime: u64, compute: u64, over: u32) -> LatencyObservation {
        LatencyObservation {
            runtime_p95_us: Some(runtime),
            tick_compute_p95_us: Some(compute),
            tick_compute_over_limit: over,
            window_ticks: 240,
        }
    }

    #[test]
    fn governor_degrades_with_hysteresis_and_restores_after_the_hold() {
        // 120 Hz: 5 s = 600 ticks, 30 s = 3600 ticks.
        let mut g = Governor::new(&policy(), 10_000, |ms| ms * 120 / 1000);
        let bad = obs(20_000, 1_000, 0);
        let good = obs(2_000, 1_000, 0);
        assert_eq!(
            g.decide(0, Some(&bad), Quality::High, Quality::High, false),
            Some(GovernorDecision::Degrade(Quality::Medium))
        );
        // Not again before 600 ticks.
        assert_eq!(
            g.decide(599, Some(&bad), Quality::Medium, Quality::High, false),
            None
        );
        assert_eq!(
            g.decide(600, Some(&bad), Quality::Medium, Quality::High, false),
            Some(GovernorDecision::Degrade(Quality::Low))
        );
        // Nothing lower than low.
        assert_eq!(
            g.decide(5_000, Some(&bad), Quality::Low, Quality::High, false),
            None
        );
        // Healthy from 6000; a grab interrupts the hold.
        assert_eq!(
            g.decide(6_000, Some(&good), Quality::Low, Quality::High, false),
            None
        );
        assert_eq!(
            g.decide(7_000, Some(&good), Quality::Low, Quality::High, true),
            None
        );
        assert_eq!(
            g.decide(7_001, Some(&good), Quality::Low, Quality::High, false),
            None
        );
        assert_eq!(
            g.decide(10_600, Some(&good), Quality::Low, Quality::High, false),
            None
        );
        assert_eq!(
            g.decide(10_601, Some(&good), Quality::Low, Quality::High, false),
            Some(GovernorDecision::Restore(Quality::Medium))
        );
        // Criterion B by count of ticks over the limit.
        let mut g = Governor::new(&policy(), 10_000, |ms| ms * 120 / 1000);
        assert_eq!(
            g.decide(
                0,
                Some(&obs(1_000, 1_000, 12)),
                Quality::Medium,
                Quality::Medium,
                false
            ),
            Some(GovernorDecision::Degrade(Quality::Low))
        );
    }
}
