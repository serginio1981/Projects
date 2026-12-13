//! Adapters between the engine and the outside world.
//!
//! Part A defines the traits and the adapters needed without a network: input from an
//! `input-script`, input from a recorded session log, null output and in-memory output. Part B
//! implements the network ones (WebSocket, peripheral link) on the same traits.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use starkpel_core::common::{CaseRef, CommandOrigin, SessionUser};
use starkpel_core::input_script::{
    open_session_commands, CompiledScript, InputScript, ScriptError, ScriptEvent,
};
use starkpel_core::peripheral::PeripheralInputs;
use starkpel_core::ws::SceneState as SceneStateDto;
use starkpel_lightfield::ViewSetDescription;
use thiserror::Error;

use crate::inputs::{CommandInput, IngressFrame, TickInputs, TickOutputs};

/// Source of hand frames (Leap service, WebSocket `hand_frame`, script, replay).
pub trait HandInput {
    /// Frames received since the previous call, oldest first, with `t_capture_ns` on the
    /// runtime clock.
    fn poll_hands(&mut self, tick: u64, now_ns: u64) -> Vec<IngressFrame>;
}

/// Source of peripheral levels (serial node, simulated link, WebSocket `peripheral_state`).
pub trait PeripheralInput {
    /// Effective levels now; `None` keeps the previous ones. The adapter applies its own
    /// timeout and returns the fail-safe "disconnected" levels when the link is lost.
    fn poll_peripheral(&mut self, tick: u64, now_ns: u64) -> Option<PeripheralInputs>;
}

/// Source of commands (WebSocket `command`, script, local console).
pub trait CommandSource {
    /// Commands received since the previous call, in arrival order.
    fn poll_commands(&mut self, tick: u64, now_ns: u64) -> Vec<CommandInput>;
}

/// Everything one tick consumes, gathered from the adapters. The runner fills in the times,
/// the latency observation and the integrity flag.
pub trait TickSource {
    /// Inputs for tick `tick` (step counter value), read at `now_ns`.
    fn poll(&mut self, tick: u64, now_ns: u64) -> TickInputs;
    /// No more inputs will come (end of a script or of a log).
    fn finished(&self, tick: u64) -> bool {
        let _ = tick;
        false
    }
}

/// Three separate adapters seen as one [`TickSource`] (what part B composes).
pub struct SplitInputs<H, P, C> {
    /// Hands.
    pub hands: H,
    /// Peripheral.
    pub peripheral: P,
    /// Commands.
    pub commands: C,
}

impl<H: HandInput, P: PeripheralInput, C: CommandSource> TickSource for SplitInputs<H, P, C> {
    fn poll(&mut self, tick: u64, now_ns: u64) -> TickInputs {
        TickInputs {
            t_ns: now_ns,
            peripheral: self.peripheral.poll_peripheral(tick, now_ns),
            commands: self.commands.poll_commands(tick, now_ns),
            hand_frames: self.hands.poll_hands(tick, now_ns),
            ..TickInputs::default()
        }
    }
}

/// Receives what each tick produced (frames, events). Part B fans it out to the WebSocket
/// clients and to the display.
pub trait FrameOutput {
    /// Called once per tick, after the recorder.
    fn emit(&mut self, outputs: &TickOutputs);
}

/// Discards everything.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullOutput;

impl FrameOutput for NullOutput {
    fn emit(&mut self, _outputs: &TickOutputs) {}
}

/// Keeps every tick's outputs (tests). The list is shared: keep a clone of the
/// `MemoryOutput` to read what the runner emitted. `keep_last` bounds the memory.
#[derive(Debug, Default, Clone)]
pub struct MemoryOutput {
    /// Outputs kept, oldest first.
    pub ticks: Arc<Mutex<Vec<TickOutputs>>>,
    /// Maximum number kept (0 = unbounded).
    pub keep_last: usize,
}

impl MemoryOutput {
    /// A copy of the outputs kept so far.
    #[must_use]
    pub fn snapshot(&self) -> Vec<TickOutputs> {
        self.ticks.lock().map(|t| t.clone()).unwrap_or_default()
    }
}

impl FrameOutput for MemoryOutput {
    fn emit(&mut self, outputs: &TickOutputs) {
        if let Ok(mut ticks) = self.ticks.lock() {
            ticks.push(outputs.clone());
            if self.keep_last > 0 && ticks.len() > self.keep_last {
                let excess = ticks.len() - self.keep_last;
                ticks.drain(..excess);
            }
        }
    }
}

/// Errors of a light-field display driver.
#[derive(Debug, Error)]
pub enum DisplayError {
    /// The device is not available.
    #[error("display unavailable: {0}")]
    Unavailable(String),
    /// The view set does not match the device.
    #[error("view set rejected: {0}")]
    ViewSet(String),
}

/// Driver of a real light-field display: receives the scene state and the view-set
/// description of `starkpel-lightfield`. Defined here, not implemented (no device in part A).
pub trait LightFieldDisplay {
    /// Presents one frame.
    ///
    /// # Errors
    /// See [`DisplayError`].
    fn present(
        &mut self,
        scene: &SceneStateDto,
        view_set: &ViewSetDescription,
    ) -> Result<(), DisplayError>;
}

/// Errors of the script adapter.
#[derive(Debug, Error)]
pub enum ScriptInputError {
    /// The script does not compile at this tick rate.
    #[error("script: {0}")]
    Script(#[from] ScriptError),
    /// `open_session` names an operator outside `authorized_users`.
    #[error("open_session: {0}")]
    OpenSession(String),
}

/// Input from an `input-script`: hand frames, peripheral levels and commands at their ticks
/// (origin `script`). `open_session` expands to `confirm_case_identity`, `set_operator` and
/// `start_session` with the loaded case and the permit's users.
pub struct ScriptInput {
    events: BTreeMap<u64, TickInputs>,
    end: u64,
    tick0: Option<u64>,
    offsets: Vec<u64>,
}

impl ScriptInput {
    /// Compiles a script. Times are relative to the first polled tick; `t0_ns` is the runtime
    /// clock at that tick (hand frames get `t_capture_ns = t0_ns + t`).
    ///
    /// # Errors
    /// See [`ScriptInputError`].
    pub fn new(
        script: &InputScript,
        tick_rate_hz: u32,
        t0_ns: u64,
        case: &CaseRef,
        users: &[SessionUser],
    ) -> Result<Self, ScriptInputError> {
        let compiled = CompiledScript::new(script, tick_rate_hz)?;
        let mut events: BTreeMap<u64, TickInputs> = BTreeMap::new();
        for e in compiled.events(t0_ns) {
            let slot = events.entry(e.tick_offset).or_default();
            match e.event {
                ScriptEvent::Peripheral(p) => slot.peripheral = Some(p),
                ScriptEvent::Command(c) => slot
                    .commands
                    .push(CommandInput::new(CommandOrigin::Script, c)),
                ScriptEvent::OpenSession { operator_index } => {
                    let cmds = open_session_commands(*case, users, operator_index)
                        .map_err(|e| ScriptInputError::OpenSession(e.to_string()))?;
                    slot.commands.extend(
                        cmds.into_iter()
                            .map(|c| CommandInput::new(CommandOrigin::Script, c)),
                    );
                }
                ScriptEvent::HandFrame(frame) => slot.hand_frames.push(IngressFrame {
                    t_ingress_ns: frame.t_capture_ns,
                    frame,
                }),
            }
        }
        // The input-script contract starts the simulated peripheral connected, released and
        // with stop inactive. Without this the engine keeps its fail-safe "disconnected"
        // levels until the script's first `peripheral` step.
        let first = events.entry(0).or_default();
        if first.peripheral.is_none() {
            first.peripheral = Some(PeripheralInputs::INITIAL);
        }
        let offsets = events.keys().copied().collect();
        Ok(Self {
            events,
            end: compiled.end_tick_offset(),
            tick0: None,
            offsets,
        })
    }

    /// Ticks (relative) that carry at least one event.
    #[must_use]
    pub fn event_offsets(&self) -> &[u64] {
        &self.offsets
    }
}

impl TickSource for ScriptInput {
    fn poll(&mut self, tick: u64, now_ns: u64) -> TickInputs {
        let t0 = *self.tick0.get_or_insert(tick);
        let mut inputs = self
            .events
            .remove(&tick.saturating_sub(t0))
            .unwrap_or_default();
        for f in &mut inputs.hand_frames {
            // Ingress is when the loop takes the frame; never before its capture.
            f.t_ingress_ns = now_ns.max(f.frame.t_capture_ns);
        }
        inputs.t_ns = now_ns;
        inputs
    }

    fn finished(&self, tick: u64) -> bool {
        self.tick0
            .is_some_and(|t0| tick.saturating_sub(t0) > self.end && self.events.is_empty())
    }
}

/// Input re-injected from a session log, tick by tick (for a replay driven by the runner;
/// [`crate::replay`] does the same without a runner and also compares the hashes).
pub struct ReplayInput {
    by_tick: BTreeMap<u64, TickInputs>,
    last: u64,
}

impl ReplayInput {
    /// Input records of a parsed log grouped by tick (`session_start` excluded: the replay
    /// opens the session itself).
    #[must_use]
    pub fn new(records: &[starkpel_core::session_log::LogRecord]) -> Self {
        use starkpel_core::session_log::LogBody;
        type Apply = Box<dyn FnOnce(&mut TickInputs)>;
        let mut by_tick: BTreeMap<u64, TickInputs> = BTreeMap::new();
        let mut last = 0;
        for r in records {
            let (tick, apply): (u64, Apply) = match &r.body {
                LogBody::InputPeripheral(p) => {
                    let v = p.inputs;
                    (
                        p.tick,
                        Box::new(move |t: &mut TickInputs| t.peripheral = Some(v)),
                    )
                }
                LogBody::InputHands(h) => {
                    let f = h.frame.clone();
                    (
                        h.tick,
                        Box::new(move |t: &mut TickInputs| {
                            t.hand_frames.push(IngressFrame {
                                t_ingress_ns: f.t_capture_ns,
                                frame: f,
                            });
                        }),
                    )
                }
                LogBody::Command(c) => {
                    let ci = CommandInput::new(c.origin, c.command.clone());
                    (
                        c.tick,
                        Box::new(move |t: &mut TickInputs| t.commands.push(ci)),
                    )
                }
                LogBody::SimConfig(s) => {
                    let change = crate::inputs::SimConfigChange {
                        quality: s.quality,
                        cause: s.cause,
                    };
                    (
                        s.tick,
                        Box::new(move |t: &mut TickInputs| t.sim_config.push(change)),
                    )
                }
                _ => continue,
            };
            last = last.max(tick);
            apply(by_tick.entry(tick).or_default());
        }
        Self { by_tick, last }
    }
}

impl TickSource for ReplayInput {
    fn poll(&mut self, tick: u64, now_ns: u64) -> TickInputs {
        let mut t = self.by_tick.remove(&tick).unwrap_or_default();
        t.t_ns = now_ns;
        t
    }

    fn finished(&self, tick: u64) -> bool {
        tick > self.last
    }
}
