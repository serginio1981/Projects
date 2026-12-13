//! The interaction engine: hand frames, peripheral and tool in; gesture events, actions and
//! targeting records out, one call per tick.
//!
//! Rules (architecture document, sections 7.3 to 7.5, and the WebSocket and pedal protocols):
//!
//! - **Midas touch**: gestures are always recognized, but an action only begins on a gesture
//!   `start` observed while interaction is enabled (`acting`: session active, supervisor
//!   allowing, peripheral connected, clutch pressed, stop not asserted) and only when the pose
//!   was reached by an observed movement (a gesture already held when the hand was acquired
//!   or when the clutch was pressed acts only after it ends and starts again).
//! - Whenever interaction stops being enabled, every action in progress ends (reason
//!   `peripheral_lost`, `stop_asserted`, `clutch_released` or `gate_closed`). A lost hand ends
//!   its actions with `tracking_lost`.
//! - Destructive tools (`resect`, `incise`) also need the tool armed and no risk alert
//!   pending. A long press of the auxiliary pedal requests arming; the runtime evaluates the
//!   request and calls [`InteractionEngine::arm`]. Tool change, stop, peripheral loss,
//!   tracking loss, an external order and the clutch released for a configurable time disarm.
//!
//! The engine is deterministic: the same inputs in the same order produce the same outputs.
//! It has no clock, threads or I/O; dwell times and timers count ticks.

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use starkpel_core::common::{ArmingCause, DestructiveTool, Tool, ToolArming};
use starkpel_core::gesture_event::{
    GestureEndReason, GestureEvent, GestureKind, GestureParams, GesturePhase,
};
use starkpel_core::hand::{Hand, HandFrame, Handedness};
use starkpel_core::math::{quat_from_contract, Plane3, Segment3, Similarity};
use starkpel_core::peripheral::PeripheralInputs;
use starkpel_core::MAX_SAFE_INTEGER;
use thiserror::Error;

use crate::actions::{
    Action, ActionEndReason, ActionOutcome, ActionPhase, BladeQuad, Capsule, ManipulationSource,
};
use crate::config::{ensure, in_range, ConfigError, GestureConfig};
use crate::features::HandFeatures;
use crate::metrics::{TargetingKind, TargetingMetrics, TargetingRecord};
use crate::pedal::{ms_to_ticks, next_tool, AuxPress, AuxPressDetector};
use crate::proximity::{snap, ProximityQuery, Snapped};
use crate::recognizer::{hand_index, EventContext, HandView, Recognized, Recognizers, HANDS};
use crate::tracking::{HandTracker, Observation, Rejection, TickReport, TrackState};

/// Motion scaling and snapping of one tool.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolSettings {
    /// Tool displacement = `motion_scale` x hand displacement, in [0.05, 1].
    pub motion_scale: f32,
    /// Confirmed points are snapped to the surface when within `snap_radius_m`.
    pub snap: bool,
}

/// [`ToolSettings`] of every tool.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolTable {
    /// `navigate`.
    pub navigate: ToolSettings,
    /// `clip`.
    pub clip: ToolSettings,
    /// `measure`.
    pub measure: ToolSettings,
    /// `annotate`.
    pub annotate: ToolSettings,
    /// `retract`.
    pub retract: ToolSettings,
    /// `resect`.
    pub resect: ToolSettings,
    /// `incise`.
    pub incise: ToolSettings,
}

impl ToolTable {
    /// Settings of a tool.
    #[must_use]
    pub fn get(&self, tool: Tool) -> ToolSettings {
        match tool {
            Tool::Navigate => self.navigate,
            Tool::Clip => self.clip,
            Tool::Measure => self.measure,
            Tool::Annotate => self.annotate,
            Tool::Retract => self.retract,
            Tool::Resect => self.resect,
            Tool::Incise => self.incise,
        }
    }

    /// Mutable settings of a tool.
    pub fn get_mut(&mut self, tool: Tool) -> &mut ToolSettings {
        match tool {
            Tool::Navigate => &mut self.navigate,
            Tool::Clip => &mut self.clip,
            Tool::Measure => &mut self.measure,
            Tool::Annotate => &mut self.annotate,
            Tool::Retract => &mut self.retract,
            Tool::Resect => &mut self.resect,
            Tool::Incise => &mut self.incise,
        }
    }

    /// Sets the motion scale of the rehearsal tools (`retract`, `resect`, `incise`), as
    /// `rehearsal.motion_scale` of the procedure template does.
    pub fn set_rehearsal_motion_scale(&mut self, motion_scale: f32) {
        for tool in [Tool::Retract, Tool::Resect, Tool::Incise] {
            self.get_mut(tool).motion_scale = motion_scale;
        }
    }
}

/// Configuration of the interaction machine.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct InteractionConfig {
    /// Step rate, Hz (converts the millisecond values to ticks).
    pub tick_rate_hz: u32,
    /// Long press of the auxiliary pedal, ms (`hello.inputs.aux_long_press_ms`).
    pub aux_long_press_ms: u32,
    /// An armed tool is disarmed after the clutch has been released for this long, ms
    /// (`hello.inputs.disarm_after_clutch_released_ms`).
    pub disarm_after_clutch_released_ms: u32,
    /// Detect auxiliary pedal presses (disable when the presses are evaluated elsewhere, for
    /// example when replaying recorded commands).
    pub detect_aux: bool,
    /// Motion scaling and snapping per tool.
    pub tools: ToolTable,
    /// Snap distance, metres.
    pub snap_radius_m: f32,
    /// Radius of the resection capsule, metres.
    pub resect_radius_m: f32,
    /// The blade must move at least this much (either end) before a new swept quad, metres.
    pub blade_min_step_m: f32,
    /// A pinch places at the aim of a pointing gesture that ended at most this many ticks
    /// before.
    pub aim_link_ticks: u32,
    /// The point placed is the aim this many ticks before the pointing gesture ended (at
    /// most 60): moving the hand from pointing to pinching drags the index tip, so the aim
    /// is taken before that movement.
    pub aim_lookback_ticks: u32,
    /// Window of the tremor and jitter metrics, ticks (at most 60).
    pub metrics_window_ticks: u32,
}

impl InteractionConfig {
    /// Default values (provisional, to be calibrated with users).
    pub const DEFAULT: InteractionConfig = InteractionConfig {
        tick_rate_hz: 120,
        aux_long_press_ms: 600,
        disarm_after_clutch_released_ms: 10_000,
        detect_aux: true,
        tools: ToolTable {
            navigate: ToolSettings {
                motion_scale: 1.0,
                snap: false,
            },
            clip: ToolSettings {
                motion_scale: 1.0,
                snap: false,
            },
            measure: ToolSettings {
                motion_scale: 1.0,
                snap: true,
            },
            annotate: ToolSettings {
                motion_scale: 1.0,
                snap: true,
            },
            retract: ToolSettings {
                motion_scale: 0.5,
                snap: true,
            },
            resect: ToolSettings {
                motion_scale: 0.5,
                snap: false,
            },
            incise: ToolSettings {
                motion_scale: 0.5,
                snap: false,
            },
        },
        snap_radius_m: 0.005,
        resect_radius_m: 0.003,
        blade_min_step_m: 0.0005,
        aim_link_ticks: 24,
        aim_lookback_ticks: 12,
        metrics_window_ticks: 12,
    };

    /// Checks the ranges (the contract ranges where the contracts define them).
    pub fn validate(&self) -> Result<(), ConfigError> {
        ensure(
            (1..=1000).contains(&self.tick_rate_hz),
            "interaction.tick_rate_hz",
            "must be in [1, 1000]",
        )?;
        ensure(
            (100..=10_000).contains(&self.aux_long_press_ms),
            "interaction.aux_long_press_ms",
            "must be in [100, 10000]",
        )?;
        ensure(
            (100..=3_600_000).contains(&self.disarm_after_clutch_released_ms),
            "interaction.disarm_after_clutch_released_ms",
            "must be in [100, 3600000]",
        )?;
        ensure(
            Tool::ALL
                .iter()
                .all(|t| in_range(f64::from(self.tools.get(*t).motion_scale), 0.05, 1.0)),
            "interaction.tools",
            "motion_scale must be in [0.05, 1]",
        )?;
        ensure(
            in_range(f64::from(self.snap_radius_m), 0.0, 0.05),
            "interaction.snap_radius_m",
            "must be in [0, 0.05] m",
        )?;
        ensure(
            in_range(f64::from(self.resect_radius_m), 1e-4, 0.05),
            "interaction.resect_radius_m",
            "must be in [0.0001, 0.05] m",
        )?;
        ensure(
            in_range(f64::from(self.blade_min_step_m), 0.0, 0.05),
            "interaction.blade_min_step_m",
            "must be in [0, 0.05] m",
        )?;
        ensure(
            self.aim_link_ticks <= 1200,
            "interaction.aim_link_ticks",
            "must be at most 1200",
        )?;
        ensure(
            self.aim_lookback_ticks < AIM_HISTORY as u32,
            "interaction.aim_lookback_ticks",
            "must be at most 63",
        )?;
        ensure(
            (1..=60).contains(&self.metrics_window_ticks),
            "interaction.metrics_window_ticks",
            "must be in [1, 60]",
        )
    }

    /// Steps of the long press: `ceil(aux_long_press_ms * tick_rate_hz / 1000)`.
    #[must_use]
    pub fn aux_long_press_ticks(&self) -> u64 {
        ms_to_ticks(self.aux_long_press_ms, self.tick_rate_hz)
    }

    /// Steps of the clutch-released disarm timeout.
    #[must_use]
    pub fn disarm_timeout_ticks(&self) -> u64 {
        ms_to_ticks(self.disarm_after_clutch_released_ms, self.tick_rate_hz)
    }
}

impl Default for InteractionConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// One hand frame and its ingress time (runtime monotonic clock, ns), for the freshness
/// check.
#[derive(Debug, Clone, Copy)]
pub struct TimedFrame<'a> {
    /// The frame.
    pub frame: &'a HandFrame,
    /// When the runtime received it, same clock as `t_capture_ns`.
    pub t_ingress_ns: u64,
}

/// Conditions the runtime owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeGate {
    /// A session is active.
    pub session_active: bool,
    /// The supervisor state is `active` or `degraded` (and no halt is latched).
    pub supervisor_allows: bool,
    /// A risk event is pending acknowledgement (blocks the destructive tools).
    pub risk_pending: bool,
}

impl RuntimeGate {
    /// Session active, supervisor allowing, no risk pending.
    pub const OPEN: RuntimeGate = RuntimeGate {
        session_active: true,
        supervisor_allows: true,
        risk_pending: false,
    };

    /// No session.
    pub const CLOSED: RuntimeGate = RuntimeGate {
        session_active: false,
        supervisor_allows: false,
        risk_pending: false,
    };
}

/// Inputs of one tick.
#[derive(Clone, Copy)]
pub struct StepInput<'a> {
    /// Tick number. A value below the previous one is treated as the previous one.
    pub tick: u64,
    /// Hand frames received since the previous tick, in arrival order.
    pub frames: &'a [TimedFrame<'a>],
    /// Peripheral state at this tick (the fail-safe rule is applied).
    pub peripheral: PeripheralInputs,
    /// Runtime conditions.
    pub gate: RuntimeGate,
    /// Surface queries for snapping and metrics.
    pub proximity: Option<&'a dyn ProximityQuery>,
}

impl<'a> StepInput<'a> {
    /// Inputs with the gate open and no surface.
    #[must_use]
    pub fn new(tick: u64, frames: &'a [TimedFrame<'a>], peripheral: PeripheralInputs) -> Self {
        Self {
            tick,
            frames,
            peripheral,
            gate: RuntimeGate::OPEN,
            proximity: None,
        }
    }
}

impl std::fmt::Debug for StepInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StepInput")
            .field("tick", &self.tick)
            .field("frames", &self.frames)
            .field("peripheral", &self.peripheral)
            .field("gate", &self.gate)
            .field("proximity", &self.proximity.is_some())
            .finish()
    }
}

/// Outputs of one tick or command.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StepOutput {
    /// Gesture events (contract `gesture_event`), in order.
    pub gesture_events: Vec<GestureEvent>,
    /// Actions, in order.
    pub actions: Vec<Action>,
    /// Targeting records of the precision actions confirmed in this tick.
    pub targeting: Vec<TargetingRecord>,
}

/// Why arming was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ArmError {
    /// The tool to arm is not the active tool.
    #[error("the tool to arm is not the active tool")]
    NotActiveTool,
    /// The peripheral is disconnected or the stop is asserted.
    #[error("the peripheral is disconnected or the stop is asserted")]
    PeripheralNotReady,
}

/// Aim of a pointing gesture (cursor of `measure` and `annotate`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AimCursor {
    /// Cursor position (scaled index tip, snapped when close to the surface), metres.
    pub position: Vec3,
    /// The cursor is on the surface.
    pub snapped: bool,
    /// Pointing gesture.
    pub gesture_id: u64,
    /// The pointing gesture is still active.
    pub active: bool,
}

/// Aim samples kept per hand (ring buffer).
const AIM_HISTORY: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Aim {
    gesture_id: u64,
    start_t_capture_ns: u64,
    tip0: Vec3,
    cursor: Snapped,
    ended_tick: Option<u64>,
    history: [(u64, Snapped); AIM_HISTORY],
    len: usize,
    next: usize,
}

impl Aim {
    fn new(
        gesture_id: u64,
        start_t_capture_ns: u64,
        tip0: Vec3,
        tick: u64,
        cursor: Snapped,
    ) -> Self {
        let mut aim = Aim {
            gesture_id,
            start_t_capture_ns,
            tip0,
            cursor,
            ended_tick: None,
            history: [(tick, cursor); AIM_HISTORY],
            len: 0,
            next: 0,
        };
        aim.push(tick, cursor);
        aim
    }

    fn push(&mut self, tick: u64, cursor: Snapped) {
        self.cursor = cursor;
        self.history[self.next] = (tick, cursor);
        self.next = (self.next + 1) % AIM_HISTORY;
        self.len = (self.len + 1).min(AIM_HISTORY);
    }

    /// The latest cursor at or before `tick`, else the oldest one kept.
    fn cursor_at(&self, tick: u64) -> Snapped {
        let kept = &self.history[..self.len];
        kept.iter()
            .filter(|(t, _)| *t <= tick)
            .max_by_key(|(t, _)| *t)
            .or_else(|| kept.iter().min_by_key(|(t, _)| *t))
            .map_or(self.cursor, |(_, c)| *c)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ActionState {
    Manipulation {
        source: ManipulationSource,
        pivot: Vec3,
        orientation0: Quat,
        transform: Similarity,
    },
    Clip {
        palm0: Vec3,
        plane: Plane3,
    },
    Retract {
        grab0: Vec3,
        anchor: Vec3,
        target: Vec3,
    },
    Resect {
        pinch0: Vec3,
        capsule: Capsule,
    },
    Incise {
        palm0: Vec3,
        blade: Segment3,
        emitted: Segment3,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ActiveAction {
    id: u64,
    gesture_id: u64,
    tool: Tool,
    /// `None` for the two-hand manipulation.
    hand: Option<Handedness>,
    start_t_capture_ns: u64,
    motion_scale: f32,
    state: ActionState,
}

impl ActiveAction {
    fn involves(&self, hand: Handedness) -> bool {
        self.hand.is_none_or(|h| h == hand)
    }

    fn message(&self, phase: ActionPhase, swept: Option<BladeQuad>) -> Action {
        let hand = self.hand.unwrap_or(Handedness::Right);
        let id = self.id;
        match self.state {
            ActionState::Manipulation {
                source,
                pivot,
                transform,
                ..
            } => Action::ModelManipulation {
                id,
                phase,
                source,
                pivot,
                transform,
            },
            ActionState::Clip { plane, .. } => Action::ClipPlane {
                id,
                phase,
                hand,
                plane,
            },
            ActionState::Retract { anchor, target, .. } => Action::TissueGrab {
                id,
                phase,
                hand,
                anchor,
                target,
            },
            ActionState::Resect { capsule, .. } => Action::ResectStroke {
                id,
                phase,
                hand,
                capsule,
            },
            ActionState::Incise { emitted, .. } => Action::BladeSweep {
                id,
                phase,
                hand,
                blade: emitted,
                swept,
            },
        }
    }

    fn outcome(&self, reason: ActionEndReason) -> ActionOutcome {
        let resect = matches!(self.state, ActionState::Resect { .. });
        let manipulation = matches!(self.state, ActionState::Manipulation { .. });
        match reason {
            ActionEndReason::Released => ActionOutcome::Committed,
            ActionEndReason::ClutchReleased if !resect => ActionOutcome::Committed,
            ActionEndReason::Superseded if manipulation => ActionOutcome::Committed,
            _ => ActionOutcome::Discarded,
        }
    }
}

/// Tools whose actions are precision actions for the targeting metrics.
fn is_precision_tool(tool: Tool) -> bool {
    matches!(
        tool,
        Tool::Measure | Tool::Annotate | Tool::Retract | Tool::Resect | Tool::Incise
    )
}

fn end_reason_of(reason: GestureEndReason) -> ActionEndReason {
    match reason {
        GestureEndReason::Released => ActionEndReason::Released,
        GestureEndReason::TrackingLost => ActionEndReason::TrackingLost,
        GestureEndReason::Superseded => ActionEndReason::Superseded,
        GestureEndReason::Cancelled => ActionEndReason::Cancelled,
    }
}

fn hand_view(tracker: &HandTracker, report: TickReport) -> HandView<'_> {
    HandView {
        features: tracker.features(),
        frame: tracker.last_frame(),
        confidence: tracker.confidence(),
        fresh: report.fresh,
        can_start: tracker.state() == TrackState::Tracked,
    }
}

/// Values of the current tick used while processing it.
#[derive(Clone, Copy)]
struct TickContext<'a> {
    tick: u64,
    acting: bool,
    halt_allowed: bool,
    risk_pending: bool,
    proximity: Option<&'a dyn ProximityQuery>,
}

/// The interaction engine. See the module documentation.
#[derive(Debug, Clone)]
pub struct InteractionEngine {
    config: GestureConfig,
    trackers: [HandTracker; 2],
    recognizers: Recognizers,
    aux: AuxPressDetector,
    tool: Tool,
    tools_enabled: Vec<Tool>,
    armed: Option<(DestructiveTool, u64)>,
    actions: Vec<ActiveAction>,
    aims: [Option<Aim>; 2],
    metrics: TargetingMetrics,
    next_action_id: u64,
    last_tick: Option<u64>,
    prev_peripheral: PeripheralInputs,
    clutch_released_since: Option<u64>,
    acting: bool,
    all_lost_reported: bool,
    halt_reported: Option<u64>,
}

impl InteractionEngine {
    /// An engine with a validated configuration, tool `navigate`, every tool enabled.
    pub fn new(config: GestureConfig) -> Result<Self, ConfigError> {
        config.validate()?;
        let tracker = |h| HandTracker::new(h, config.tracking, config.filter, config.features);
        Ok(Self {
            config,
            trackers: [tracker(Handedness::Left), tracker(Handedness::Right)],
            recognizers: Recognizers::new(config.recognizers),
            aux: AuxPressDetector::new(config.interaction.aux_long_press_ticks()),
            tool: Tool::Navigate,
            tools_enabled: Tool::ALL.to_vec(),
            armed: None,
            actions: Vec::new(),
            aims: [None; 2],
            metrics: TargetingMetrics::default(),
            next_action_id: 1,
            last_tick: None,
            // Before the first step the peripheral state is unknown: the fail-safe state of the
            // pedal protocol (section 9.2), as before the first STATUS of a real link.
            prev_peripheral: PeripheralInputs::DISCONNECTED,
            clutch_released_since: None,
            acting: false,
            all_lost_reported: false,
            halt_reported: None,
        })
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &GestureConfig {
        &self.config
    }

    /// Active tool.
    #[must_use]
    pub fn tool(&self) -> Tool {
        self.tool
    }

    /// Tools reachable with the auxiliary pedal.
    #[must_use]
    pub fn tools_enabled(&self) -> &[Tool] {
        &self.tools_enabled
    }

    /// Sets the tools reachable with the auxiliary pedal (`tools_enabled` of the template).
    pub fn set_tools_enabled(&mut self, tools: &[Tool]) {
        self.tools_enabled = Tool::ALL
            .iter()
            .copied()
            .filter(|t| tools.contains(t))
            .collect();
    }

    /// Sets the motion scale of `retract`, `resect` and `incise` (template
    /// `rehearsal.motion_scale`, in [0.05, 1]).
    pub fn set_rehearsal_motion_scale(&mut self, motion_scale: f32) -> Result<(), ConfigError> {
        let mut config = self.config;
        config
            .interaction
            .tools
            .set_rehearsal_motion_scale(motion_scale);
        config.validate()?;
        self.config = config;
        Ok(())
    }

    /// Armed destructive tool.
    #[must_use]
    pub fn armed(&self) -> Option<DestructiveTool> {
        self.armed.map(|(tool, _)| tool)
    }

    /// Interaction was enabled at the last tick.
    #[must_use]
    pub fn interaction_enabled(&self) -> bool {
        self.acting
    }

    /// Last tick processed.
    #[must_use]
    pub fn last_tick(&self) -> Option<u64> {
        self.last_tick
    }

    /// Tracker of a hand (state, features, counters).
    #[must_use]
    pub fn tracker(&self, hand: Handedness) -> &HandTracker {
        &self.trackers[hand_index(hand)]
    }

    /// Tracking state of a hand.
    #[must_use]
    pub fn tracking_state(&self, hand: Handedness) -> TrackState {
        self.tracker(hand).state()
    }

    /// Features of a hand (last accepted observation).
    #[must_use]
    pub fn features(&self, hand: Handedness) -> Option<&HandFeatures> {
        self.tracker(hand).features()
    }

    /// Filtered hands (contract `Hand`), left first.
    #[must_use]
    pub fn filtered_hands(&self) -> Vec<Hand> {
        self.trackers
            .iter()
            .filter_map(HandTracker::filtered_hand)
            .collect()
    }

    /// The latest event of every active gesture.
    #[must_use]
    pub fn active_gestures(&self) -> Vec<GestureEvent> {
        self.recognizers.active_events()
    }

    /// Number of continuous actions in progress.
    #[must_use]
    pub fn active_action_count(&self) -> usize {
        self.actions.len()
    }

    /// Aim cursor of a hand (the last pointing gesture, while active or recently ended).
    #[must_use]
    pub fn cursor(&self, hand: Handedness) -> Option<AimCursor> {
        self.aims[hand_index(hand)].map(|aim| AimCursor {
            position: aim.cursor.point,
            snapped: aim.cursor.snapped,
            gesture_id: aim.gesture_id,
            active: aim.ended_tick.is_none(),
        })
    }

    /// Targeting metrics summary.
    #[must_use]
    pub fn metrics(&self) -> &TargetingMetrics {
        &self.metrics
    }

    /// Sets (or clears) the target of the targeting error metric.
    pub fn set_target(&mut self, target: Option<Vec3>) {
        self.metrics.target = target.filter(|t| t.is_finite());
    }

    fn command_tick(&self) -> u64 {
        self.last_tick.unwrap_or(0)
    }

    /// Changes the tool (after the runtime accepted `set_tool`). Ends the actions in progress
    /// and disarms (cause `tool_changed`), also when `tool` is already the active tool
    /// (ws-protocol, `set_tool`: "the tool is left disarmed, also if it is the same one").
    pub fn set_tool(&mut self, tool: Tool) -> StepOutput {
        let mut out = StepOutput::default();
        let tick = self.command_tick();
        self.end_actions(|_| true, ActionEndReason::ToolChanged, tick, None, &mut out);
        self.disarm_internal(ArmingCause::ToolChanged, tick, &mut out);
        self.tool = tool;
        self.aims = [None; 2];
        out
    }

    /// Arms the active destructive tool (after the runtime accepted `arm_tool`). Arming an
    /// armed tool changes nothing (empty output). Refused before the first step and while the
    /// last step saw the peripheral disconnected or the stop asserted.
    pub fn arm(
        &mut self,
        tool: DestructiveTool,
        cause: ArmingCause,
    ) -> Result<StepOutput, ArmError> {
        if self.tool != Tool::from(tool) {
            return Err(ArmError::NotActiveTool);
        }
        let p = self.prev_peripheral;
        if !p.connected || p.stop_asserted {
            return Err(ArmError::PeripheralNotReady);
        }
        let mut out = StepOutput::default();
        if self.armed.is_none() {
            let tick = self.command_tick();
            self.armed = Some((tool, tick));
            out.actions.push(Action::Arming(ToolArming {
                tick,
                tool,
                armed: true,
                cause,
            }));
        }
        Ok(out)
    }

    /// Disarms for an external cause (`command`, `mode_changed`, `operator_change`, `reset`,
    /// `session_end`...). Ends the destructive actions in progress.
    pub fn disarm(&mut self, cause: ArmingCause) -> StepOutput {
        let mut out = StepOutput::default();
        let tick = self.command_tick();
        self.disarm_internal(cause, tick, &mut out);
        out
    }

    /// Ends every action and every gesture (`cancelled`); held poses must be released and
    /// formed again before they act.
    pub fn cancel_all(&mut self) -> StepOutput {
        let mut out = StepOutput::default();
        let tick = self.command_tick();
        self.end_actions(|_| true, ActionEndReason::Cancelled, tick, None, &mut out);
        out.actions.push(Action::CancelAll {
            reason: ActionEndReason::Cancelled,
        });
        let ctx = EventContext {
            tick,
            acting: self.acting,
        };
        let views = [
            hand_view(&self.trackers[0], TickReport::default()),
            hand_view(&self.trackers[1], TickReport::default()),
        ];
        let mut recognized = Vec::new();
        self.recognizers.cancel_all(ctx, &views, &mut recognized);
        out.gesture_events
            .extend(recognized.into_iter().map(|r| r.event));
        self.aims = [None; 2];
        out
    }

    /// Processes one tick.
    pub fn step(&mut self, input: &StepInput<'_>) -> StepOutput {
        // Ticks are 53-bit integers in the contracts; larger values are clamped.
        let requested = input.tick.min(MAX_SAFE_INTEGER);
        let tick = self.last_tick.map_or(requested, |t| requested.max(t));
        self.last_tick = Some(tick);
        let p = input.peripheral.fail_safe();
        let gate = input.gate;
        let mut out = StepOutput::default();

        // 1. Observations.
        for timed in input.frames {
            self.ingest(tick, timed);
        }
        let reports = [
            self.trackers[0].finish_tick(tick),
            self.trackers[1].finish_tick(tick),
        ];

        // 2. Interaction gate.
        let acting = gate.session_active
            && gate.supervisor_allows
            && p.connected
            && p.clutch_pressed
            && !p.stop_asserted;
        self.acting = acting;
        let ctx = TickContext {
            tick,
            acting,
            halt_allowed: gate.session_active
                && p.connected
                && p.clutch_pressed
                && !p.stop_asserted,
            risk_pending: gate.risk_pending,
            proximity: input.proximity,
        };
        if p.clutch_pressed {
            self.clutch_released_since = None;
        } else {
            self.clutch_released_since.get_or_insert(tick);
            self.halt_reported = None;
        }

        // 3. Level rule: nothing continues without interaction enabled.
        if !acting {
            let reason = if !p.connected {
                ActionEndReason::PeripheralLost
            } else if p.stop_asserted {
                ActionEndReason::StopAsserted
            } else if !p.clutch_pressed {
                ActionEndReason::ClutchReleased
            } else {
                ActionEndReason::GateClosed
            };
            self.end_actions(|_| true, reason, tick, ctx.proximity, &mut out);
        }
        if gate.risk_pending {
            self.end_actions(
                |a| a.tool.as_destructive().is_some(),
                ActionEndReason::RiskPending,
                tick,
                ctx.proximity,
                &mut out,
            );
        }
        if !p.connected && self.prev_peripheral.connected {
            out.actions.push(Action::CancelAll {
                reason: ActionEndReason::PeripheralLost,
            });
        } else if p.connected && p.stop_asserted && !self.prev_peripheral.stop_asserted {
            out.actions.push(Action::CancelAll {
                reason: ActionEndReason::StopAsserted,
            });
        }

        // 4. Disarm causes of the peripheral and of the clutch timer.
        if !p.connected {
            self.disarm_internal(ArmingCause::PeripheralLost, tick, &mut out);
        } else if p.stop_asserted {
            self.disarm_internal(ArmingCause::StopAsserted, tick, &mut out);
        } else if let (Some((_, armed_at)), Some(released_at)) =
            (self.armed, self.clutch_released_since)
        {
            let since = armed_at.max(released_at);
            if tick.saturating_sub(since) >= self.config.interaction.disarm_timeout_ticks() {
                self.disarm_internal(ArmingCause::ClutchReleasedTimeout, tick, &mut out);
            }
        }

        // 5. Auxiliary pedal.
        if self.config.interaction.detect_aux {
            match self.aux.step(tick, p) {
                Some(AuxPress::Short) => {
                    if let Some(next) = next_tool(self.tool, &self.tools_enabled) {
                        out.actions.push(Action::NextTool {
                            current: self.tool,
                            next,
                        });
                    }
                }
                Some(AuxPress::Long) => {
                    if let (Some(tool), None) = (self.tool.as_destructive(), self.armed) {
                        out.actions.push(Action::ArmActiveTool { tool });
                    }
                }
                None => {}
            }
        }

        // 6. Tracking losses and reacquisitions.
        let event_ctx = EventContext { tick, acting };
        let mut recognized: Vec<Recognized> = Vec::new();
        for (i, hand) in HANDS.iter().copied().enumerate() {
            if reports[i].lost {
                let had_action = self.actions.iter().any(|a| a.involves(hand));
                let had_gesture = self.recognizers.active(hand).is_some()
                    || self.recognizers.active_two_hand().is_some();
                self.end_actions(
                    |a| a.involves(hand),
                    ActionEndReason::TrackingLost,
                    tick,
                    ctx.proximity,
                    &mut out,
                );
                let view = hand_view(&self.trackers[i], reports[i]);
                self.recognizers
                    .hand_lost(hand, event_ctx, &view, &mut recognized);
                self.aims[i] = None;
                if had_action || (had_gesture && acting) {
                    out.actions.push(Action::TrackingLost { hand: Some(hand) });
                    self.disarm_internal(ArmingCause::TrackingLost, tick, &mut out);
                }
            }
            if reports[i].reacquired {
                self.recognizers.hand_reacquired(hand);
            }
        }
        let all_lost = gate.session_active
            && p.connected
            && p.clutch_pressed
            && self.trackers.iter().all(|t| t.state() == TrackState::Lost);
        if all_lost && !self.all_lost_reported {
            out.actions.push(Action::TrackingLost { hand: None });
            self.disarm_internal(ArmingCause::TrackingLost, tick, &mut out);
        }
        self.all_lost_reported = all_lost;

        // 7. Recognizers.
        {
            let views = [
                hand_view(&self.trackers[0], reports[0]),
                hand_view(&self.trackers[1], reports[1]),
            ];
            self.recognizers.update(
                event_ctx,
                &views,
                self.tool == Tool::Navigate,
                &mut recognized,
            );
        }

        // 8. Interaction.
        for r in &recognized {
            out.gesture_events.push(r.event);
            self.on_gesture(r, &ctx, &mut out);
        }
        self.prev_peripheral = p;
        out
    }

    fn ingest(&mut self, tick: u64, timed: &TimedFrame<'_>) {
        let frame = timed.frame;
        let in_contract_range =
            frame.frame_id <= MAX_SAFE_INTEGER && frame.t_capture_ns <= MAX_SAFE_INTEGER;
        for (i, hand) in HANDS.iter().enumerate() {
            if !in_contract_range {
                if frame.hands.iter().any(|h| h.handedness == *hand) {
                    self.trackers[i].reject(Rejection::OutOfRange);
                }
                continue;
            }
            let mut matching = frame.hands.iter().filter(|h| h.handedness == *hand);
            match (matching.next(), matching.next()) {
                (Some(observed), None) => {
                    // A refused observation is counted by the tracker; nothing else to do.
                    let _ = self.trackers[i].observe(
                        tick,
                        Observation {
                            hand: observed,
                            frame_id: frame.frame_id,
                            t_capture_ns: frame.t_capture_ns,
                            t_ingress_ns: timed.t_ingress_ns,
                        },
                    );
                }
                (Some(_), Some(_)) => self.trackers[i].reject(Rejection::Duplicate),
                (None, _) => {}
            }
        }
    }

    fn disarm_internal(&mut self, cause: ArmingCause, tick: u64, out: &mut StepOutput) {
        let Some((tool, _)) = self.armed.take() else {
            return;
        };
        self.end_actions(
            |a| a.tool.as_destructive().is_some(),
            ActionEndReason::Disarmed,
            tick,
            None,
            out,
        );
        out.actions.push(Action::Arming(ToolArming {
            tick,
            tool,
            armed: false,
            cause,
        }));
    }

    fn end_actions(
        &mut self,
        mut which: impl FnMut(&ActiveAction) -> bool,
        reason: ActionEndReason,
        tick: u64,
        proximity: Option<&dyn ProximityQuery>,
        out: &mut StepOutput,
    ) {
        let mut i = 0;
        while i < self.actions.len() {
            if which(&self.actions[i]) {
                let action = self.actions.remove(i);
                self.finish(action, reason, tick, proximity, out);
            } else {
                i += 1;
            }
        }
    }

    fn finish(
        &mut self,
        action: ActiveAction,
        reason: ActionEndReason,
        tick: u64,
        proximity: Option<&dyn ProximityQuery>,
        out: &mut StepOutput,
    ) {
        let outcome = action.outcome(reason);
        out.actions
            .push(action.message(ActionPhase::End { reason, outcome }, None));
        if outcome == ActionOutcome::Discarded && is_precision_tool(action.tool) {
            self.metrics.cancelled(action.tool, reason);
        }
        if let (ActionState::Resect { capsule, .. }, ActionOutcome::Committed, Some(hand)) =
            (action.state, outcome, action.hand)
        {
            let surface = snap(proximity, capsule.b, 0.0, false);
            let record = self.record(
                tick,
                TargetingKind::ResectCommit,
                hand,
                action.gesture_id,
                action.start_t_capture_ns,
                &surface,
                action.motion_scale,
            );
            out.targeting.push(record);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        tick: u64,
        kind: TargetingKind,
        hand: Handedness,
        gesture_id: u64,
        start_t_capture_ns: u64,
        point: &Snapped,
        motion_scale: f32,
    ) -> TargetingRecord {
        let tracker = &self.trackers[hand_index(hand)];
        let (_, t_capture_ns) = tracker.last_frame();
        let stats = tracker.tip_stats(tick, self.config.interaction.metrics_window_ticks);
        self.metrics.confirm(TargetingRecord {
            tick,
            t_capture_ns,
            kind,
            hand,
            gesture_id,
            position: point.point,
            snapped: point.snapped,
            surface_distance_m: point.surface_distance_m,
            target_distance_m: None,
            time_since_gesture_start_s: t_capture_ns.saturating_sub(start_t_capture_ns) as f64
                * 1e-9,
            tremor_rms_m: stats.tremor_rms_m,
            jitter_std_m: stats.jitter_std_m,
            motion_scale,
            cancellations_before: 0,
        })
    }

    fn on_gesture(&mut self, r: &Recognized, ctx: &TickContext<'_>, out: &mut StepOutput) {
        let event = &r.event;
        let kind = event.gesture();
        if let (Some(hand), GestureKind::Point) = (r.hand, kind) {
            self.update_aim(hand, event, ctx);
        }
        if let (Some(hand), GestureKind::OpenPalm, false) =
            (r.hand, kind, event.phase == GesturePhase::End)
        {
            if ctx.halt_allowed && self.halt_reported != Some(event.gesture_id) {
                self.halt_reported = Some(event.gesture_id);
                self.end_actions(
                    |_| true,
                    ActionEndReason::UserHalt,
                    ctx.tick,
                    ctx.proximity,
                    out,
                );
                out.actions.push(Action::Halt { hand });
            }
        }
        match event.phase {
            GesturePhase::Start => {
                if ctx.acting && r.eligible {
                    self.on_start(r, kind, ctx, out);
                }
            }
            GesturePhase::Update => self.on_update(r, out),
            GesturePhase::End => {
                let reason = end_reason_of(event.end_reason.unwrap_or(GestureEndReason::Cancelled));
                let id = event.gesture_id;
                self.end_actions(|a| a.gesture_id == id, reason, ctx.tick, ctx.proximity, out);
            }
        }
    }

    fn update_aim(&mut self, hand: Handedness, event: &GestureEvent, ctx: &TickContext<'_>) {
        let i = hand_index(hand);
        let settings = self.config.interaction.tools.get(self.tool);
        let radius = self.config.interaction.snap_radius_m;
        let tip = Vec3::from_array(event.position);
        match event.phase {
            GesturePhase::Start => {
                self.aims[i] = Some(Aim::new(
                    event.gesture_id,
                    event.t_capture_ns,
                    tip,
                    ctx.tick,
                    snap(ctx.proximity, tip, radius, settings.snap),
                ));
            }
            GesturePhase::Update => {
                if let Some(aim) = self.aims[i]
                    .as_mut()
                    .filter(|a| a.gesture_id == event.gesture_id)
                {
                    let scaled = aim.tip0 + (tip - aim.tip0) * settings.motion_scale;
                    aim.push(ctx.tick, snap(ctx.proximity, scaled, radius, settings.snap));
                }
            }
            GesturePhase::End => {
                if let Some(aim) = self.aims[i]
                    .as_mut()
                    .filter(|a| a.gesture_id == event.gesture_id)
                {
                    aim.ended_tick = Some(ctx.tick);
                }
            }
        }
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_action_id;
        self.next_action_id = self.next_action_id.saturating_add(1);
        id
    }

    fn has_action(&self, tool: Tool) -> bool {
        self.actions.iter().any(|a| a.tool == tool)
    }

    fn begin(&mut self, action: ActiveAction, out: &mut StepOutput) {
        out.actions.push(action.message(ActionPhase::Begin, None));
        self.actions.push(action);
    }

    fn on_start(
        &mut self,
        r: &Recognized,
        kind: GestureKind,
        ctx: &TickContext<'_>,
        out: &mut StepOutput,
    ) {
        let event = &r.event;
        let tool = self.tool;
        let settings = self.config.interaction.tools.get(tool);
        let k = settings.motion_scale;
        let armed_ok = |engine: &Self| {
            !ctx.risk_pending && engine.armed.map(|(t, _)| Tool::from(t)) == Some(tool)
        };
        let new = |engine: &mut Self, hand: Option<Handedness>, state: ActionState| ActiveAction {
            id: engine.next_id(),
            gesture_id: event.gesture_id,
            tool,
            hand,
            start_t_capture_ns: event.t_capture_ns,
            motion_scale: k,
            state,
        };
        if kind == GestureKind::TwoHandPinch {
            if tool == Tool::Navigate && !self.has_action(Tool::Navigate) {
                let action = new(
                    self,
                    None,
                    ActionState::Manipulation {
                        source: ManipulationSource::TwoHandPinch,
                        pivot: Vec3::from_array(event.position),
                        orientation0: Quat::IDENTITY,
                        transform: Similarity::IDENTITY,
                    },
                );
                self.begin(action, out);
            }
            return;
        }
        let Some(hand) = r.hand else {
            return;
        };
        let Some(f) = self.trackers[hand_index(hand)].features().copied() else {
            return;
        };
        match (tool, kind) {
            (Tool::Navigate, GestureKind::Grab) if !self.has_action(Tool::Navigate) => {
                let action = new(
                    self,
                    Some(hand),
                    ActionState::Manipulation {
                        source: ManipulationSource::Grab(hand),
                        pivot: f.palm_position,
                        orientation0: f.orientation,
                        transform: Similarity::IDENTITY,
                    },
                );
                self.begin(action, out);
            }
            (Tool::Clip, GestureKind::FlatHand) if !self.has_action(Tool::Clip) => {
                if let Ok(plane) = Plane3::new(f.palm_position, f.palm_normal) {
                    let action = new(
                        self,
                        Some(hand),
                        ActionState::Clip {
                            palm0: f.palm_position,
                            plane,
                        },
                    );
                    self.begin(action, out);
                }
            }
            (Tool::Measure | Tool::Annotate, GestureKind::Pinch) => {
                self.place(hand, event, &f, ctx, out);
            }
            (Tool::Retract, GestureKind::Grab | GestureKind::Pinch) => {
                let grab0 = if kind == GestureKind::Grab {
                    f.palm_position
                } else {
                    f.pinch_point
                };
                let anchor = snap(
                    ctx.proximity,
                    grab0,
                    self.config.interaction.snap_radius_m,
                    settings.snap,
                );
                let action = new(
                    self,
                    Some(hand),
                    ActionState::Retract {
                        grab0,
                        anchor: anchor.point,
                        target: anchor.point,
                    },
                );
                self.begin(action, out);
                let record = self.record(
                    ctx.tick,
                    TargetingKind::RetractGrab,
                    hand,
                    event.gesture_id,
                    event.t_capture_ns,
                    &anchor,
                    k,
                );
                out.targeting.push(record);
            }
            (Tool::Resect, GestureKind::Pinch)
                if !self.has_action(Tool::Resect) && armed_ok(self) =>
            {
                let capsule = Capsule {
                    a: f.pinch_point,
                    b: f.pinch_point,
                    radius_m: self.config.interaction.resect_radius_m,
                };
                let action = new(
                    self,
                    Some(hand),
                    ActionState::Resect {
                        pinch0: f.pinch_point,
                        capsule,
                    },
                );
                self.begin(action, out);
            }
            (Tool::Incise, GestureKind::FlatHand)
                if !self.has_action(Tool::Incise) && armed_ok(self) =>
            {
                let action = new(
                    self,
                    Some(hand),
                    ActionState::Incise {
                        palm0: f.palm_position,
                        blade: f.blade,
                        emitted: f.blade,
                    },
                );
                self.begin(action, out);
                let mid = snap(ctx.proximity, f.blade.point_at(0.5), 0.0, false);
                let record = self.record(
                    ctx.tick,
                    TargetingKind::InciseStart,
                    hand,
                    event.gesture_id,
                    event.t_capture_ns,
                    &mid,
                    k,
                );
                out.targeting.push(record);
            }
            _ => {}
        }
    }

    fn place(
        &mut self,
        hand: Handedness,
        event: &GestureEvent,
        f: &HandFeatures,
        ctx: &TickContext<'_>,
        out: &mut StepOutput,
    ) {
        let tool = self.tool;
        let settings = self.config.interaction.tools.get(tool);
        let link = u64::from(self.config.interaction.aim_link_ticks);
        let lookback = u64::from(self.config.interaction.aim_lookback_ticks);
        let linked = self.aims[hand_index(hand)].and_then(|aim| {
            let ended = aim.ended_tick?;
            (ctx.tick.saturating_sub(ended) <= link).then_some((aim, ended))
        });
        let (point, start) = match linked {
            Some((aim, ended)) => (
                aim.cursor_at(ended.saturating_sub(lookback)),
                aim.start_t_capture_ns,
            ),
            None => (
                snap(
                    ctx.proximity,
                    f.pinch_point,
                    self.config.interaction.snap_radius_m,
                    settings.snap,
                ),
                event.t_capture_ns,
            ),
        };
        let (kind, action) = if tool == Tool::Measure {
            (
                TargetingKind::MeasurePoint,
                Action::PlaceMeasurePoint {
                    hand,
                    point: point.point,
                    snapped: point.snapped,
                },
            )
        } else {
            (
                TargetingKind::Annotation,
                Action::PlaceAnnotation {
                    hand,
                    position: point.point,
                    snapped: point.snapped,
                },
            )
        };
        out.actions.push(action);
        let record = self.record(
            ctx.tick,
            kind,
            hand,
            event.gesture_id,
            start,
            &point,
            settings.motion_scale,
        );
        out.targeting.push(record);
    }

    fn on_update(&mut self, r: &Recognized, out: &mut StepOutput) {
        let event = &r.event;
        let Some(index) = self
            .actions
            .iter()
            .position(|a| a.gesture_id == event.gesture_id)
        else {
            return;
        };
        let features = r
            .hand
            .and_then(|hand| self.trackers[hand_index(hand)].features().copied());
        let min_step = self.config.interaction.blade_min_step_m;
        let action = &mut self.actions[index];
        let k = action.motion_scale;
        let mut swept = None;
        let changed = match (&mut action.state, features, &event.params) {
            (
                ActionState::Manipulation {
                    pivot, transform, ..
                },
                _,
                GestureParams::TwoHandPinch(params),
            ) => {
                let rotation = quat_from_contract(params.rotation).unwrap_or(Quat::IDENTITY);
                let scale = (params.scale as f32).max(1e-3);
                let mid = *pivot + (Vec3::from_array(event.position) - *pivot) * k;
                *transform = Similarity {
                    translation: mid - rotation * (*pivot * scale),
                    rotation,
                    scale,
                };
                true
            }
            (
                ActionState::Manipulation {
                    pivot,
                    orientation0,
                    transform,
                    ..
                },
                Some(f),
                _,
            ) => {
                let rotation = (f.orientation * orientation0.inverse()).normalize();
                let palm = *pivot + (f.palm_position - *pivot) * k;
                *transform = Similarity {
                    translation: palm - rotation * *pivot,
                    rotation,
                    scale: 1.0,
                };
                true
            }
            (ActionState::Clip { palm0, plane }, Some(f), _) => {
                let point = *palm0 + (f.palm_position - *palm0) * k;
                match Plane3::new(point, f.palm_normal) {
                    Ok(p) => {
                        *plane = p;
                        true
                    }
                    Err(_) => false,
                }
            }
            (
                ActionState::Retract {
                    grab0,
                    anchor,
                    target,
                },
                Some(f),
                params,
            ) => {
                let grab = if matches!(params, GestureParams::Grab(_)) {
                    f.palm_position
                } else {
                    f.pinch_point
                };
                *target = *anchor + (grab - *grab0) * k;
                true
            }
            (ActionState::Resect { pinch0, capsule }, Some(f), _) => {
                capsule.b = capsule.a + (f.pinch_point - *pinch0) * k;
                true
            }
            (
                ActionState::Incise {
                    palm0,
                    blade,
                    emitted,
                },
                Some(f),
                _,
            ) => {
                let offset = (f.palm_position - *palm0) * (k - 1.0);
                *blade = Segment3::new(f.blade.a + offset, f.blade.b + offset);
                let moved = blade.a.distance(emitted.a).max(blade.b.distance(emitted.b));
                if moved >= min_step && moved > 0.0 {
                    swept = Some(BladeQuad {
                        corners: [emitted.a, emitted.b, blade.b, blade.a],
                    });
                    *emitted = *blade;
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if changed {
            let message = action.message(ActionPhase::Update, swept);
            out.actions.push(message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interaction_defaults_and_ranges() {
        let c = InteractionConfig::DEFAULT;
        assert_eq!(c.validate(), Ok(()));
        assert_eq!(c.aux_long_press_ticks(), 72);
        assert_eq!(c.disarm_timeout_ticks(), 1200);
        let mut bad = c;
        bad.tools.resect.motion_scale = 1.5;
        assert_eq!(bad.validate().unwrap_err().field, "interaction.tools");
        let mut bad = c;
        bad.aux_long_press_ms = 50;
        assert!(bad.validate().is_err());
        let mut table = c.tools;
        table.set_rehearsal_motion_scale(0.25);
        assert_eq!(table.incise.motion_scale, 0.25);
        assert_eq!(table.measure.motion_scale, 1.0);
    }
}
