//! What enters and leaves one engine tick.

use std::sync::Arc;

use starkpel_core::command::RuntimeCommand;
use starkpel_core::common::{CommandOrigin, Quality};
use starkpel_core::hand::HandFrame;
use starkpel_core::ids::SessionId;
use starkpel_core::peripheral::PeripheralInputs;
use starkpel_core::session_log::{SimConfigCause, WrittenRecord};
use starkpel_core::time::Timestamp;
use starkpel_core::ws::{SceneState as SceneStateDto, WsEvent};

/// A hand frame as it entered the runtime: `t_capture_ns` already on the runtime clock, plus
/// the ingress instant (same clock), for the freshness check and the latency probes. The
/// engine checks freshness (`gesture.tracking.max_frame_age_ms`) before consuming a frame, so
/// every recorded frame is fresh and a replay can use `t_ingress_ns = t_capture_ns`.
#[derive(Debug, Clone, PartialEq)]
pub struct IngressFrame {
    /// The frame (table frame, metres).
    pub frame: HandFrame,
    /// When the adapter handed it to the loop, runtime clock, nanoseconds.
    pub t_ingress_ns: u64,
}

/// A command to evaluate in this tick.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandInput {
    /// Where it came from.
    pub origin: CommandOrigin,
    /// `seq` of the WebSocket message that carried it (only for origin `ws`).
    pub ref_seq: Option<u64>,
    /// The command (already decoded and validated against its contract).
    pub command: RuntimeCommand,
}

impl CommandInput {
    /// A command with an origin and no WebSocket reference.
    #[must_use]
    pub fn new(origin: CommandOrigin, command: RuntimeCommand) -> Self {
        Self {
            origin,
            ref_seq: None,
            command,
        }
    }
}

/// A change of simulation settings decided outside the engine (device shadow, local
/// configuration) or read back from a session log (`sim_config` record).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimConfigChange {
    /// New quality.
    pub quality: Quality,
    /// Why. A configured-quality change from the shadow uses `shadow` or `local`; during a
    /// replay the recorded causes come back as they were.
    pub cause: SimConfigCause,
}

/// Latency measurements over the policy window, computed outside the engine
/// ([`crate::LatencyProbes::observation`]). They enter as data so that the decision they lead
/// to is recorded (`sim_config`) and a replay does not depend on the clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LatencyObservation {
    /// p95 of `ingress_to_frame_emit` over the window, microseconds; `None` without samples.
    pub runtime_p95_us: Option<u64>,
    /// p95 of the tick compute time over the window, microseconds; `None` without samples.
    pub tick_compute_p95_us: Option<u64>,
    /// Ticks of the window whose compute time exceeded the policy limit.
    pub tick_compute_over_limit: u32,
    /// Length of the window, ticks.
    pub window_ticks: u32,
}

/// Everything one tick consumes. Nothing in the engine reads a clock: instants arrive here.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TickInputs {
    /// Runtime monotonic clock at the start of the tick, nanoseconds. Used for the `t_ns` of
    /// log records; a value lower than the previous tick's is treated as the previous one.
    pub t_ns: u64,
    /// Wall clock, for `started_at` / `ended_at` of the session log. Without it the engine
    /// uses the Unix epoch (and the records say so: that time is not real).
    pub wall_time: Option<Timestamp>,
    /// Hand frames received since the previous tick, oldest first.
    pub hand_frames: Vec<IngressFrame>,
    /// Effective peripheral levels at this tick. `None` keeps the previous levels (the
    /// engine starts with the fail-safe "disconnected" state).
    pub peripheral: Option<PeripheralInputs>,
    /// Commands to evaluate in this tick, in arrival order.
    pub commands: Vec<CommandInput>,
    /// External changes of simulation settings, in order (shadow, local configuration, or
    /// the `sim_config` records of a replayed log).
    pub sim_config: Vec<SimConfigChange>,
    /// Latency measurements for the degradation policy.
    pub latency: Option<LatencyObservation>,
    /// The runtime could not record the session (write error, saturated queue): the
    /// supervisor raises `integrity_incident`.
    pub integrity_incident: bool,
    /// Identifier for a session started in this tick. Without it the engine derives one
    /// deterministically from the boot identifier and the tick.
    pub session_id: Option<SessionId>,
    /// Duration of the previous simulation step, milliseconds, measured by the caller; only
    /// shown in `scene_state.sim.step_time_ms` (never recorded, so it cannot break a replay).
    pub sim_step_time_ms: Option<f64>,
}

/// One `scene_state` frame and the binary payloads that go with it.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// The `scene_state` DTO (validated against its contract before being returned).
    pub scene_state: SceneStateDto,
    /// Particle positions (case frame, metres) while the deformable simulation is active.
    pub particles: Option<Arc<[[f32; 3]]>>,
    /// Surface topology (`version`, triangle indices) when it changed since the previous
    /// frame, or on the first frame of a case with a simulation region.
    pub topology: Option<(u32, Arc<[u32]>)>,
}

/// What a tick produced.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TickOutputs {
    /// Value of the step counter after this tick (steps completed since the runtime started).
    pub tick: u64,
    /// A frame, on the ticks of the frame schedule.
    pub frame: Option<Frame>,
    /// Events for the WebSocket clients, in order. `command_result` carries the `ref_seq`
    /// of its command; part B replaces it with `null` in the copies for other connections.
    pub events: Vec<WsEvent>,
    /// Session-log lines produced in this tick, in order, already chained (the engine owns the
    /// hash chain; the recorder only stores the bytes). `records[0]` with `seq` 0 opens a new
    /// log; a `session_end` closes it.
    pub records: Vec<WrittenRecord>,
    /// A session started in this tick: the recorder opens `<session_id>.jsonl`.
    pub session_started: Option<SessionId>,
    /// The session ended in this tick (its `session_end` is the last of `records`).
    pub session_ended: Option<SessionId>,
    /// Hand frames rejected in this tick because they break their contract (non-finite,
    /// out of range); they are neither consumed nor recorded.
    pub rejected_frames: u32,
    /// Hand frames dropped because more than `inputs.max_hand_frames_per_tick` arrived.
    pub dropped_frames: u32,
    /// A simulation step ran in this tick (the caller times it for `sim_step`).
    pub sim_stepped: bool,
    /// Supervisor state after this tick.
    pub supervisor_state: Option<starkpel_core::common::SupervisorState>,
}
