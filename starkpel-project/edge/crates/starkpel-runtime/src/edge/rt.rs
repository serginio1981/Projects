//! The real-time thread (`rt-loop` of `docs/07`): a dedicated OS thread runs the fixed-step
//! loop (engine + recorder, through [`Runner`]) on the monotonic clock. It does no network or
//! file I/O and never waits for another thread: inputs are taken from bounded queues without
//! blocking, outputs leave through one bounded channel with `try_send`, and the session-log
//! bytes go to the `recorder` thread ([`super::recorder_thread`]) the same way.
//!
//! Snapshots and frames (`docs/07`, 2.3): the engine runs with a snapshot at every tick, so
//! `ingress_to_frame_emit` does not include a wait for a frame tick; the fan-out receives one
//! frame every `tick_rate_hz / frame_rate_hz` ticks (60 Hz by default), carrying any topology
//! produced by the ticks in between, with `scene_state.frame` counting the frames sent.
//!
//! Late-loop policy: when a step ends after the instant of the next one, up to
//! `max_catchup_steps` steps run back to back; if the loop is still late, the schedule is
//! shifted and the ticks given up are counted (`RtStats::ticks_lost`). The simulated state
//! depends on the step count and the recorded inputs, never on the wall clock, so shifting
//! does not affect determinism.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use starkpel_core::common::{CommandOrigin, SessionEndReason, SupervisorReason, SupervisorState};
use starkpel_core::peripheral::PeripheralInputs;
use starkpel_core::time::{Clock, SystemWallClock, Timestamp, WallClock};
use starkpel_core::ws::WsEvent;
use starkpel_hid::HostState;
use starkpel_scene::CaseData;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::mpsc::Sender;

use crate::adapters::{FrameOutput, TickSource};
use crate::config::RuntimeConfig;
use crate::engine::{Engine, EngineIdentity, SessionPermit};
use crate::inputs::{CommandInput, Frame, SimConfigChange, TickInputs, TickOutputs};
use crate::recorder::{SessionRecorder, SinkFactory};
use crate::runner::Runner;

use super::hub::{ConnId, OutItem, RtStatus, SurfaceSnapshot, TickOut};
use super::queues::{HandQueue, PeripheralMailbox, RtStats};

/// A command for the loop, with the WebSocket connection that sent it (if any).
pub type QueuedCommand = (CommandInput, Option<ConnId>);

/// Decisions that reach the loop between two ticks (Qx of `docs/07`).
#[derive(Debug, Clone)]
pub enum RtControl {
    /// A change of the configured quality (device shadow, local setting).
    SimConfig(SimConfigChange),
    /// Sets or revokes the session permit.
    SetPermit(Option<SessionPermit>),
    /// Queues a command before any command of Q3 in the next tick.
    Command(QueuedCommand),
    /// Sets the permit the agent just granted (or revokes it) and then queues the command
    /// that asked for it (`start_session`), so the command sees the permit.
    Authorized {
        /// Permit to set first.
        permit: Option<SessionPermit>,
        /// The command, taken before any command of Q3 in the next tick.
        command: QueuedCommand,
    },
    /// Ends the session (`shutdown`), closes the recorder and stops the loop.
    Shutdown,
}

/// What the loop needs from the rest of the process.
pub struct RtWiring {
    /// Runtime clock.
    pub clock: Arc<dyn Clock>,
    /// Published counters.
    pub stats: Arc<RtStats>,
    /// Q1.
    pub hands: Arc<HandQueue>,
    /// S2.
    pub peripheral: Arc<PeripheralMailbox>,
    /// Q3.
    pub commands: Receiver<QueuedCommand>,
    /// Qx.
    pub control: Receiver<RtControl>,
    /// Q7, to the fan-out.
    pub out: Sender<OutItem>,
    /// `host_state` for the peripheral heartbeat (index of [`HostState`] values).
    pub host_state: Arc<AtomicU8>,
    /// Late steps run back to back before shifting the schedule.
    pub max_catchup_steps: u32,
}

/// What the loop is built from (the engine is built on the loop thread).
pub struct RtSetup {
    /// Engine configuration.
    pub config: RuntimeConfig,
    /// Engine identity.
    pub identity: EngineIdentity,
    /// Case to load.
    pub case: Option<Arc<CaseData>>,
    /// Initial permit.
    pub permit: Option<SessionPermit>,
    /// Where session logs go (normally the `recorder` thread); `None` records nothing.
    pub sink: Option<Box<dyn SinkFactory>>,
}

/// Why the loop could not start.
#[derive(Debug, thiserror::Error)]
pub enum RtStartError {
    /// The engine refused the configuration or the case.
    #[error("engine: {0}")]
    Engine(String),
    /// The thread could not be spawned.
    #[error("thread: {0}")]
    Thread(String),
}

/// Encodes a host state for [`RtWiring::host_state`].
#[must_use]
pub const fn host_state_code(state: SupervisorState) -> u8 {
    match state {
        SupervisorState::Idle | SupervisorState::Ready => 0,
        SupervisorState::Active | SupervisorState::Degraded => 1,
        SupervisorState::Paused | SupervisorState::Stopped => 2,
        SupervisorState::Fault => 3,
    }
}

/// Decodes [`host_state_code`].
#[must_use]
pub const fn host_state_from_code(code: u8) -> HostState {
    match code {
        1 => HostState::SessionActive,
        2 => HostState::Paused,
        3 => HostState::Fault,
        _ => HostState::Idle,
    }
}

/// Inputs of one tick, taken from the queues without waiting.
struct ChannelInputs {
    hands: Arc<HandQueue>,
    peripheral: Arc<PeripheralMailbox>,
    commands: Rc<Receiver<QueuedCommand>>,
    max_commands: usize,
    pending_sim: Rc<RefCell<Vec<SimConfigChange>>>,
    pending_commands: Rc<RefCell<VecDeque<QueuedCommand>>>,
    ws_origins: Rc<RefCell<VecDeque<Option<ConnId>>>>,
    last_levels: Rc<Cell<PeripheralInputs>>,
    wall: SystemWallClock,
    stats: Arc<RtStats>,
}

impl ChannelInputs {
    fn take_command(&mut self, inputs: &mut TickInputs, (command, conn): QueuedCommand) {
        if command.origin == CommandOrigin::Ws {
            self.ws_origins.borrow_mut().push_back(conn);
        }
        inputs.commands.push(command);
    }
}

impl TickSource for ChannelInputs {
    fn poll(&mut self, _tick: u64, now_ns: u64) -> TickInputs {
        let mut inputs = TickInputs {
            t_ns: now_ns,
            ..TickInputs::default()
        };
        self.hands.drain_nowait(&mut inputs.hand_frames);
        self.stats
            .hand_frames
            .fetch_add(inputs.hand_frames.len() as u64, Ordering::Relaxed);
        inputs.peripheral = self.peripheral.take_nowait(now_ns);
        if let Some(levels) = inputs.peripheral {
            self.last_levels.set(levels);
        }
        while inputs.commands.len() < self.max_commands {
            let first = self.pending_commands.borrow_mut().pop_front();
            match first {
                Some(queued) => self.take_command(&mut inputs, queued),
                None => break,
            }
        }
        while inputs.commands.len() < self.max_commands {
            match self.commands.try_recv() {
                Ok(queued) => self.take_command(&mut inputs, queued),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        inputs.sim_config = std::mem::take(&mut *self.pending_sim.borrow_mut());
        inputs.wall_time = Some(self.wall.now_utc());
        inputs
    }
}

/// Hands each tick's outputs to the fan-out without waiting.
struct HubOutput {
    out: Sender<OutItem>,
    stats: Arc<RtStats>,
    host_state: Arc<AtomicU8>,
    ws_origins: Rc<RefCell<VecDeque<Option<ConnId>>>>,
    /// One snapshot in this many ticks becomes a frame of the fan-out.
    output_every: u64,
    /// Topology of a snapshot that did not become a frame (sent with the next frame).
    pending_topology: Option<(u32, Arc<[u32]>)>,
    /// Frames handed to the fan-out (`scene_state.frame`).
    frames_out: u64,
}

impl HubOutput {
    /// The frame of the fan-out for this tick's snapshot, if this tick is a frame tick.
    fn frame_for_output(&mut self, outputs: &TickOutputs) -> Option<Frame> {
        let snapshot = outputs.frame.as_ref()?;
        if snapshot.topology.is_some() {
            self.pending_topology.clone_from(&snapshot.topology);
        }
        if !snapshot.scene_state.tick.is_multiple_of(self.output_every) {
            return None;
        }
        self.frames_out += 1;
        let mut frame = snapshot.clone();
        frame.topology = self.pending_topology.take();
        frame.scene_state.frame = self.frames_out;
        Some(frame)
    }
}

impl FrameOutput for HubOutput {
    fn emit(&mut self, outputs: &TickOutputs) {
        let frame = self.frame_for_output(outputs);
        let stats = &self.stats;
        stats.ticks.store(outputs.tick, Ordering::Relaxed);
        if frame.is_some() {
            stats.frames.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(state) = outputs.supervisor_state {
            stats.set_supervisor(state);
            self.host_state
                .store(host_state_code(state), Ordering::Relaxed);
        }
        for e in &outputs.events {
            if let WsEvent::SupervisorTransition(t) = e {
                if matches!(t.to, SupervisorState::Paused | SupervisorState::Stopped)
                    && t.reasons.contains(&SupervisorReason::TrackingLost)
                {
                    stats.tracking_losses.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        if frame.is_none() && outputs.events.is_empty() {
            return;
        }
        let mut origins = self.ws_origins.borrow_mut();
        let events = outputs
            .events
            .iter()
            .map(|e| {
                let conn = match e {
                    WsEvent::CommandResult(r) if r.origin == CommandOrigin::Ws => {
                        origins.pop_front().flatten()
                    }
                    _ => None,
                };
                (e.clone(), conn)
            })
            .collect();
        let item = OutItem::Tick(Box::new(TickOut {
            tick: outputs.tick,
            frame,
            events,
        }));
        send(&self.out, &self.stats, item);
    }
}

fn send(out: &Sender<OutItem>, stats: &RtStats, item: OutItem) {
    let reliable = item.is_reliable();
    match out.try_send(item) {
        Ok(()) => {}
        Err(TrySendError::Full(_) | TrySendError::Closed(_)) => {
            stats.output_dropped.fetch_add(1, Ordering::Relaxed);
            if reliable {
                stats.events_lost.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

fn nanos_at(t0: u64, n: u64, rate: u64) -> u64 {
    let offset = u128::from(n) * 1_000_000_000 / u128::from(rate.max(1));
    t0.saturating_add(u64::try_from(offset).unwrap_or(u64::MAX))
}

/// Starts the loop thread. Returns once the engine is built (or failed).
///
/// # Errors
/// See [`RtStartError`].
pub fn spawn(
    setup: RtSetup,
    mut wiring: RtWiring,
) -> Result<std::thread::JoinHandle<()>, RtStartError> {
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
    let handle = std::thread::Builder::new()
        .name("rt-loop".to_owned())
        .spawn(move || {
            let built = build_runner(setup, &mut wiring);
            match built {
                Ok((runner, shared)) => {
                    let _ = ready_tx.send(Ok(()));
                    run_loop(runner, &wiring, &shared);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            }
        })
        .map_err(|e| RtStartError::Thread(e.to_string()))?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(handle),
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(RtStartError::Engine(e))
        }
        Err(_) => {
            let _ = handle.join();
            Err(RtStartError::Thread(
                "the loop thread ended early".to_owned(),
            ))
        }
    }
}

/// Queues a command that came through the control channel (a `start_session` after the
/// agent's ticket check) behind the Q3 commands already waiting, so that it never overtakes
/// a command its connection sent earlier (the connection's reader waits for the check before
/// reading more, so later commands of that connection are not in Q3 yet). Commands taken
/// from Q3 here keep their order in `pending`, which the input adapter empties first.
fn queue_control_command(
    q3: &Receiver<QueuedCommand>,
    pending: &mut VecDeque<QueuedCommand>,
    command: QueuedCommand,
) {
    while let Ok(earlier) = q3.try_recv() {
        pending.push_back(earlier);
    }
    pending.push_back(command);
}

struct Shared {
    pending_sim: Rc<RefCell<Vec<SimConfigChange>>>,
    pending_commands: Rc<RefCell<VecDeque<QueuedCommand>>>,
    /// Q3, shared with the input adapter: a command that comes through the control channel
    /// is queued after the Q3 commands already waiting (see [`queue_control_command`]).
    commands: Rc<Receiver<QueuedCommand>>,
    last_levels: Rc<Cell<PeripheralInputs>>,
    tick_rate: u64,
    report_ns: u64,
}

fn build_runner(setup: RtSetup, wiring: &mut RtWiring) -> Result<(Runner, Shared), String> {
    let RtSetup {
        mut config,
        identity,
        case,
        permit,
        sink,
    } = setup;
    let tick_rate = u64::from(config.rates.tick_rate_hz);
    let output_every = (tick_rate / u64::from(config.rates.frame_rate_hz.max(1))).max(1);
    // A snapshot at every tick (docs/07, 2.3); the output keeps the configured frame rate.
    // Replay is not affected: frames are not part of the simulated state or of the log.
    config.rates.frame_rate_hz = config.rates.tick_rate_hz;
    let report_ns = u64::from(config.latency.report_window_ms).max(1000) * 1_000_000;
    let max_commands = usize::try_from(config.inputs.max_commands_per_tick).unwrap_or(8);
    let recorder = sink.map(|sink| SessionRecorder::new(sink, &config.recording));
    let mut engine = Engine::new(config, identity).map_err(|e| e.to_string())?;
    if let Some(case) = case {
        engine.load_case(case).map_err(|e| e.to_string())?;
    }
    engine.set_permit(permit);
    // The input adapter owns the command receiver from now on.
    let commands = Rc::new(std::mem::replace(
        &mut wiring.commands,
        std::sync::mpsc::channel().1,
    ));
    let pending_sim = Rc::new(RefCell::new(Vec::new()));
    let pending_commands = Rc::new(RefCell::new(VecDeque::new()));
    let ws_origins = Rc::new(RefCell::new(VecDeque::new()));
    let last_levels = Rc::new(Cell::new(PeripheralInputs::DISCONNECTED));
    let input = ChannelInputs {
        hands: Arc::clone(&wiring.hands),
        peripheral: Arc::clone(&wiring.peripheral),
        commands: Rc::clone(&commands),
        max_commands,
        pending_sim: Rc::clone(&pending_sim),
        pending_commands: Rc::clone(&pending_commands),
        ws_origins: Rc::clone(&ws_origins),
        last_levels: Rc::clone(&last_levels),
        wall: SystemWallClock,
        stats: Arc::clone(&wiring.stats),
    };
    let output = HubOutput {
        out: wiring.out.clone(),
        stats: Arc::clone(&wiring.stats),
        host_state: Arc::clone(&wiring.host_state),
        ws_origins,
        output_every,
        pending_topology: None,
        frames_out: 0,
    };
    let runner = Runner::new(
        engine,
        Box::new(input),
        Box::new(output),
        recorder,
        Arc::clone(&wiring.clock),
    );
    Ok((
        runner,
        Shared {
            pending_sim,
            pending_commands,
            commands,
            last_levels,
            tick_rate,
            report_ns,
        },
    ))
}

fn publish_status(runner: &Runner, wiring: &RtWiring, shared: &Shared, now: u64) {
    let engine = runner.engine();
    let report = runner.probes().report(now);
    send(
        &wiring.out,
        &wiring.stats,
        OutItem::Latency(Box::new(report)),
    );
    let wall = SystemWallClock.now_utc();
    let window_us = i64::try_from(shared.report_ns / 1000).unwrap_or(1_000_000);
    let start =
        Timestamp::from_unix_micros(wall.unix_micros().saturating_sub(window_us)).unwrap_or(wall);
    let window_s = u16::try_from((shared.report_ns / 1_000_000_000).max(1)).unwrap_or(1);
    let telemetry = runner
        .probes()
        .telemetry(now, start, window_s, engine.session_id());
    let status = RtStatus {
        tick: engine.tick_count(),
        state: engine.supervisor_state(),
        session_id: engine.session_id(),
        case: engine.case_identity().map(|c| c.case),
        peripheral: shared.last_levels.get(),
        telemetry: Some(telemetry),
    };
    send(
        &wiring.out,
        &wiring.stats,
        OutItem::Status(Box::new(status)),
    );
}

/// The surface and positions of the loaded case, for clients that connect before the
/// simulation is active.
fn publish_surface(runner: &Runner, wiring: &RtWiring) {
    let Some(model) = runner.engine().tissue_model() else {
        return;
    };
    let indices: Vec<u32> = model
        .surface_triangles()
        .iter()
        .flatten()
        .copied()
        .collect();
    let positions: Vec<[f32; 3]> = model.positions().iter().map(|v| v.to_array()).collect();
    let item = OutItem::Surface(Box::new(SurfaceSnapshot {
        tick: runner.engine().tick_count(),
        version: model.surface_version(),
        indices: indices.into(),
        positions: positions.into(),
    }));
    send(&wiring.out, &wiring.stats, item);
}

fn run_loop(mut runner: Runner, wiring: &RtWiring, shared: &Shared) {
    let stats = &wiring.stats;
    stats.running.store(true, Ordering::Relaxed);
    stats.set_supervisor(runner.engine().supervisor_state());
    let period = 1_000_000_000 / shared.tick_rate.max(1);
    let mut t0 = wiring.clock.now().0;
    let mut n: u64 = 0;
    let mut catchup: u32 = 0;
    let mut next_report = t0.saturating_add(shared.report_ns);
    publish_surface(&runner, wiring);
    publish_status(&runner, wiring, shared, t0);
    loop {
        // Decisions between ticks.
        let mut shutdown = false;
        loop {
            match wiring.control.try_recv() {
                Ok(RtControl::SimConfig(change)) => shared.pending_sim.borrow_mut().push(change),
                Ok(RtControl::SetPermit(permit)) => runner.engine_mut().set_permit(permit),
                Ok(RtControl::Command(command)) => {
                    queue_control_command(
                        &shared.commands,
                        &mut shared.pending_commands.borrow_mut(),
                        command,
                    );
                }
                Ok(RtControl::Authorized { permit, command }) => {
                    runner.engine_mut().set_permit(permit);
                    queue_control_command(
                        &shared.commands,
                        &mut shared.pending_commands.borrow_mut(),
                        command,
                    );
                }
                Ok(RtControl::Shutdown) | Err(TryRecvError::Disconnected) => {
                    shutdown = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        if shutdown {
            let report = runner.end_session(SessionEndReason::Shutdown);
            if report.recorder_error.is_some() {
                stats.recorder_errors.fetch_add(1, Ordering::Relaxed);
            }
            if runner.close().is_err() {
                stats.recorder_errors.fetch_add(1, Ordering::Relaxed);
            }
            let now = wiring.clock.now().0;
            publish_status(&runner, wiring, shared, now);
            break;
        }
        let due = nanos_at(t0, n, shared.tick_rate);
        let now = wiring.clock.now().0;
        if now < due {
            std::thread::sleep(Duration::from_nanos(due - now));
        }
        let report = runner.step();
        n += 1;
        stats
            .last_tick_ns
            .store(wiring.clock.now().0, Ordering::Relaxed);
        stats
            .max_compute_ns
            .fetch_max(report.compute_ns, Ordering::Relaxed);
        if report.overrun {
            stats.overruns.fetch_add(1, Ordering::Relaxed);
        }
        if report.recorder_error.is_some() {
            stats.recorder_errors.fetch_add(1, Ordering::Relaxed);
        }
        let now = wiring.clock.now().0;
        if now >= next_report {
            publish_status(&runner, wiring, shared, now);
            next_report = next_report.saturating_add(shared.report_ns).max(now);
        }
        let next_due = nanos_at(t0, n, shared.tick_rate);
        if now >= next_due {
            if catchup < wiring.max_catchup_steps {
                catchup += 1;
                stats.catchup_steps.fetch_add(1, Ordering::Relaxed);
            } else {
                let lost = (now - next_due) / period + 1;
                stats.ticks_lost.fetch_add(lost, Ordering::Relaxed);
                t0 = t0.saturating_add(lost.saturating_mul(period));
                catchup = 0;
            }
        } else {
            catchup = 0;
        }
    }
    stats.running.store(false, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use starkpel_core::command::RuntimeCommand;

    fn queued(c: RuntimeCommand) -> QueuedCommand {
        (CommandInput::new(CommandOrigin::Ws, c), Some(7))
    }

    fn names(pending: &VecDeque<QueuedCommand>) -> Vec<&'static str> {
        pending
            .iter()
            .map(|(c, _)| c.command.name().as_str())
            .collect()
    }

    /// A command of the control channel (the agent's ticket decision) goes behind the Q3
    /// commands sent before it: `start_session` must not overtake `confirm_case_identity` and
    /// `set_operator` still waiting in Q3.
    #[test]
    fn a_control_command_does_not_overtake_earlier_q3_commands() {
        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        let mut pending = VecDeque::new();
        tx.send(queued(RuntimeCommand::Undo {})).unwrap();
        tx.send(queued(RuntimeCommand::DisarmTool {})).unwrap();
        queue_control_command(&rx, &mut pending, queued(RuntimeCommand::StartSession {}));
        assert_eq!(names(&pending), ["undo", "disarm_tool", "start_session"]);
        // Later Q3 commands stay in Q3, after the pending ones.
        tx.send(queued(RuntimeCommand::EndSession {})).unwrap();
        assert_eq!(pending.len(), 3);
        assert!(rx.try_recv().is_ok());
    }
}
