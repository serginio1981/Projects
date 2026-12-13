//! The deterministic engine: `engine.tick(inputs) -> outputs`.
//!
//! No clocks, no I/O, no threads, no randomness. Every instant and every measurement arrives
//! in [`TickInputs`]; the same sequence of inputs gives the same scene, the same records and
//! the same `state_hash` values.
//!
//! Order inside one tick (it is also the order of the session-log records):
//!
//! 1. `input_peripheral` (when the effective levels change);
//! 2. commands: first the ones the auxiliary pedal asked for in the previous tick
//!    (origin `pedal`), then the ones in the inputs, in arrival order;
//! 3. `sim_config` from outside (shadow, local, replay) or from the latency governor;
//! 4. supervisor evaluation (gate for the gestures);
//! 5. `input_hands` and the gesture step;
//! 6. the gesture actions (navigation, clip plane, measure, annotate, grab, resect, incise);
//! 7. supervisor evaluation again (a halt or a tracking loss acts in the same tick);
//! 8. one fixed simulation step (or one playback step in `function` mode) unless the
//!    supervisor freezes them;
//! 9. warnings, `state_hash` every N ticks, and the frame on the frame schedule.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use glam::Vec3;
use sha2::{Digest, Sha256};
use starkpel_core::command::RuntimeCommand;
use starkpel_core::common::{
    ArmingCause, CaseRef, CommandOrigin, DestructiveTool, Mode, Quality, RaisedCleared, RiskEvent,
    RiskKind, RiskRegion, RiskSeverity, SessionState, SessionUser, Severity, SupervisorReason,
    SupervisorState, SupervisorTransition, Tool, ToolArming, Transform, Warning, WarningCode,
};
use starkpel_core::crypto::Sha256Hex;
use starkpel_core::hand::{HandFrame, Handedness};
use starkpel_core::ids::{SessionId, Slug, TicketId, UserId};
use starkpel_core::peripheral::{PeripheralInputs, PeripheralSource};
use starkpel_core::session_log::{
    ChainWriteError, ChainWriter, GestureRecord, InputHands, InputPeripheral, LogBody, LogDevice,
    Metric, MetricSample, MetricUnit, RiskRecord, RuntimeInfo, SimConfig as SimConfigRecord,
    SimConfigCause, StateHash,
};
use starkpel_core::time::Timestamp;
use starkpel_core::ws::{
    HistoryStatus, InputRef, PlaybackState, RecordingStatus, RiskAction,
    SceneState as SceneStateDto, SessionStatus, SimStatus, SupervisorStatus, WsEvent,
};
use starkpel_core::{Validate, MAX_SAFE_INTEGER};
use starkpel_gesture::{
    Action, ActionOutcome, ActionPhase, InteractionEngine, RuntimeGate, StepInput, StepOutput,
    TimedFrame,
};
use starkpel_scene::{
    AlternativeSummary, Alternatives, CaseData, ClipPlane, LandmarkMinDistance, Margin,
    MeasureContext, Probe, ScaleLimits, SceneState,
};
use starkpel_sim::{BladeSweep, GrabId, Region, Snapshot, TissueModel};
use thiserror::Error;

use crate::config::RuntimeConfig;
use crate::inputs::{Frame, SimConfigChange, TickInputs, TickOutputs};
use crate::supervisor::{
    self, allows_interaction, rank, reasons_for, state_for, substeps, Conditions, Governor,
    GovernorDecision,
};
use crate::thickness::RestGeometry;
use crate::tissue::{BoxedTissue, TissueFactory, TissueProximity, XpbdFactory};

/// Errors of the engine's setup calls (never of a tick: a tick does not fail, it reports).
#[derive(Debug, Error)]
pub enum EngineError {
    /// The configuration is invalid.
    #[error("invalid configuration: {0}")]
    Config(String),
    /// The case cannot be used.
    #[error("case: {0}")]
    Case(String),
    /// Not allowed while a session is active.
    #[error("not allowed while a session is active")]
    SessionActive,
}

/// The session permit for the loaded case (computed by the agent from a verified ticket, or
/// from the local development configuration when no ticket is required).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPermit {
    /// Ticket the permit comes from (`None` for a local development permit).
    pub ticket_id: Option<TicketId>,
    /// Who may operate (1 to 16).
    pub authorized_users: Vec<SessionUser>,
    /// Scope note of the approval, shown next to the case identity.
    pub scope_note: Option<String>,
}

/// Fixed facts about this runtime, written in every `session_start`.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineIdentity {
    /// Boot identifier (`runtime_boot_id`); it seeds the derived session identifiers.
    pub boot_id: String,
    /// Program, version and build target.
    pub runtime: RuntimeInfo,
    /// Device identity, when provisioned.
    pub device: Option<LogDevice>,
    /// Source of the hand frames (for example `script`, `sim_ws`, `leap`).
    pub hands_source: Slug,
    /// Source of the peripheral inputs.
    pub peripheral_source: PeripheralSource,
}

/// What the interface must show for the explicit case-identity confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseIdentity {
    /// Case title.
    pub title: String,
    /// Identifier, version and manifest hash: the values `confirm_case_identity` must repeat.
    pub case: CaseRef,
    /// Whether the bundle signature was verified.
    pub signature_verified: bool,
    /// Scope note of the session permit, if any.
    pub scope_note: Option<String>,
}

/// Phase boundaries of a tick reported by [`Engine::tick_observed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TickPhase {
    /// Frames validated and logged, gesture step done (before the actions are applied).
    GesturesDone,
    /// Right before the simulation step (rehearsal, state that advances).
    SimStepStart,
    /// Right after the simulation step.
    SimStepEnd,
}

/// Engine mode: live, or replaying a session log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineMode {
    /// Normal operation: the auxiliary-pedal detector and the latency governor run.
    Live,
    /// Replay: both are off; their decisions come back from the log as inputs.
    Replay,
}

#[derive(Debug, Clone)]
enum UndoEntry {
    Maneuver(Box<Snapshot>),
    Measurement(u64),
    Annotation(u64),
    Clip(Option<ClipPlane>),
}

struct Tissue {
    model: BoxedTissue,
    initial: Snapshot,
    geometry: RestGeometry,
    grabs: BTreeMap<u64, GrabId>,
    incision_start: BTreeMap<u64, (Snapshot, bool)>,
    sent_topology: Option<u32>,
}

struct Loaded {
    case: Arc<CaseData>,
    scene: SceneState,
    tissue: Option<Tissue>,
    alternatives: Alternatives<Snapshot>,
}

struct Session {
    id: SessionId,
    chain: ChainWriter,
    permit: SessionPermit,
    plan_baseline: bool,
    plan_final: bool,
    next_risk_id: u64,
    take: Option<(u64, Option<String>)>,
    next_take_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct WarningKey(u8, Option<usize>);

/// The deterministic engine.
pub struct Engine {
    config: RuntimeConfig,
    identity: EngineIdentity,
    factory: Box<dyn TissueFactory>,
    mode: EngineMode,
    tick: u64,
    frame: u64,
    frame_every: u64,
    last_t_ns: u64,
    wall_time: Option<Timestamp>,
    loaded: Option<Loaded>,
    permit: Option<SessionPermit>,
    identity_confirmed: bool,
    operator: Option<UserId>,
    session: Option<Session>,
    sessions_started: u64,
    gesture: InteractionEngine,
    peripheral: PeripheralInputs,
    pending_pedal: Vec<RuntimeCommand>,
    // Conditions that are not a function of the current inputs.
    user_request: bool,
    operator_handover: bool,
    tracking_lost: Option<Option<Handedness>>,
    sim_unstable: bool,
    internal_error: bool,
    integrity_incident: bool,
    state: SupervisorState,
    reasons: Vec<SupervisorReason>,
    quality: Quality,
    configured_quality: Quality,
    governor: Governor,
    warnings: BTreeMap<WarningKey, Warning>,
    probe_warnings: Vec<usize>,
    pending_risks: Vec<RiskEvent>,
    undo: VecDeque<UndoEntry>,
    manipulation_start: BTreeMap<u64, starkpel_core::math::Similarity>,
    clip_start: BTreeMap<u64, Option<ClipPlane>>,
    measure_first: Option<Vec3>,
    residual_mm: Option<f64>,
    landmark_min_mm: BTreeMap<String, f64>,
    volume_measurement: Option<u64>,
    input_ref: Option<InputRef>,
    step_time_ms: f64,
    // Per tick.
    cur_t_ns: u64,
    /// While a command is evaluated, its derived records wait here so that the `command`
    /// record precedes them in the chain.
    deferred: Option<Vec<LogBody>>,
}

const W_STOP: u8 = 0;
const W_PERIPHERAL: u8 = 1;
const W_TRACKING: u8 = 2;
const W_QUALITY: u8 = 3;
const W_SIM: u8 = 4;
const W_INTEGRITY: u8 = 5;
const W_THICKNESS: u8 = 6;
const W_LANDMARK: u8 = 7;

impl Engine {
    /// A new engine with no case, no permit and the peripheral lost (fail-safe).
    ///
    /// # Errors
    /// [`EngineError::Config`] if the configuration does not validate.
    pub fn new(config: RuntimeConfig, identity: EngineIdentity) -> Result<Self, EngineError> {
        Self::with_factory(config, identity, Box::new(XpbdFactory), EngineMode::Live)
    }

    /// Same as [`Engine::new`] with a tissue factory and a mode.
    ///
    /// # Errors
    /// [`EngineError::Config`] if the configuration does not validate.
    pub fn with_factory(
        config: RuntimeConfig,
        identity: EngineIdentity,
        factory: Box<dyn TissueFactory>,
        mode: EngineMode,
    ) -> Result<Self, EngineError> {
        config
            .validate()
            .map_err(|e| EngineError::Config(e.to_string()))?;
        let gesture = Self::new_gesture(&config, mode, None)?;
        let mut governor = Governor::new(&config.degrade, config.latency.runtime_p95_us, |ms| {
            config.ms_to_ticks(u32::try_from(ms).unwrap_or(u32::MAX))
        });
        governor.set_enabled(mode == EngineMode::Live && config.degrade.enabled);
        let frame_every =
            u64::from((config.rates.tick_rate_hz / config.rates.frame_rate_hz.max(1)).max(1));
        let quality = config.sim.quality;
        Ok(Self {
            config,
            identity,
            factory,
            mode,
            tick: 0,
            frame: 0,
            frame_every,
            last_t_ns: 0,
            wall_time: None,
            loaded: None,
            permit: None,
            identity_confirmed: false,
            operator: None,
            session: None,
            sessions_started: 0,
            gesture,
            peripheral: PeripheralInputs::DISCONNECTED,
            pending_pedal: Vec::new(),
            user_request: false,
            operator_handover: false,
            tracking_lost: None,
            sim_unstable: false,
            internal_error: false,
            integrity_incident: false,
            state: SupervisorState::Idle,
            reasons: vec![
                SupervisorReason::NoCaseLoaded,
                SupervisorReason::NoSessionPermit,
            ],
            quality,
            configured_quality: quality,
            governor,
            warnings: BTreeMap::new(),
            probe_warnings: Vec::new(),
            pending_risks: Vec::new(),
            undo: VecDeque::new(),
            manipulation_start: BTreeMap::new(),
            clip_start: BTreeMap::new(),
            measure_first: None,
            residual_mm: None,
            landmark_min_mm: BTreeMap::new(),
            volume_measurement: None,
            input_ref: None,
            step_time_ms: 0.0,
            cur_t_ns: 0,
            deferred: None,
        })
    }

    fn new_gesture(
        config: &RuntimeConfig,
        mode: EngineMode,
        case: Option<&CaseData>,
    ) -> Result<InteractionEngine, EngineError> {
        let mut gc = config.gesture;
        gc.interaction.detect_aux = mode == EngineMode::Live && gc.interaction.detect_aux;
        let mut g = InteractionEngine::new(gc).map_err(|e| EngineError::Config(e.to_string()))?;
        if let Some(case) = case {
            let t = case.template();
            g.set_tools_enabled(&t.tools_enabled);
            #[allow(clippy::cast_possible_truncation)] // validated manifest value in (0, 1]
            let scale = t.rehearsal.motion_scale as f32;
            g.set_rehearsal_motion_scale(scale)
                .map_err(|e| EngineError::Case(format!("rehearsal motion scale: {e}")))?;
        }
        Ok(g)
    }

    // ---- setup (between ticks) ----------------------------------------------------------------

    /// Loads a verified case and builds its tissue model. Refused while a session is active.
    ///
    /// # Errors
    /// [`EngineError::SessionActive`], or [`EngineError::Case`] if the scene or the tissue
    /// cannot be built.
    pub fn load_case(&mut self, case: Arc<CaseData>) -> Result<(), EngineError> {
        if self.session.is_some() {
            return Err(EngineError::SessionActive);
        }
        let limits = ScaleLimits::new(self.config.scene.scale_min, self.config.scene.scale_max)
            .map_err(|e| EngineError::Case(e.to_string()))?;
        let scene = SceneState::new(&case, limits, self.config.rates.tick_rate_hz)
            .map_err(|e| EngineError::Case(e.to_string()))?;
        let tissue = match (case.sim_region(), case.manifest().sim_region.as_ref()) {
            (Some(region), Some(desc)) => {
                let model = self
                    .factory
                    .build(
                        region,
                        &desc.material,
                        &self.config.sim,
                        self.config.rates.tick_rate_hz,
                        self.configured_quality,
                    )
                    .map_err(EngineError::Case)?;
                let initial = model.snapshot();
                let geometry = RestGeometry::new(region.nodes(), region.tetrahedra());
                Some(Tissue {
                    model,
                    initial,
                    geometry,
                    grabs: BTreeMap::new(),
                    incision_start: BTreeMap::new(),
                    sent_topology: None,
                })
            }
            _ => None,
        };
        self.gesture = Self::new_gesture(&self.config, self.mode, Some(&case))?;
        self.loaded = Some(Loaded {
            case,
            scene,
            tissue,
            alternatives: Alternatives::new(),
        });
        self.identity_confirmed = false;
        self.clear_session_scratch();
        Ok(())
    }

    /// Unloads the case. Refused while a session is active.
    ///
    /// # Errors
    /// [`EngineError::SessionActive`].
    pub fn unload_case(&mut self) -> Result<(), EngineError> {
        if self.session.is_some() {
            return Err(EngineError::SessionActive);
        }
        self.loaded = None;
        self.identity_confirmed = false;
        self.clear_session_scratch();
        Ok(())
    }

    /// Sets or revokes the session permit. During a session a revoked or expired permit does
    /// not interrupt it (`no_session_permit` is listed); without a session, revoking clears the
    /// identity confirmation and the operator.
    pub fn set_permit(&mut self, permit: Option<SessionPermit>) {
        if self.session.is_none() {
            match &permit {
                None => {
                    self.identity_confirmed = false;
                    self.operator = None;
                }
                Some(p) => {
                    if let Some(op) = &self.operator {
                        if !p.authorized_users.iter().any(|u| &u.user_id == op) {
                            self.operator = None;
                        }
                    }
                }
            }
        }
        self.permit = permit;
    }

    /// The values the interface shows for the case-identity confirmation.
    #[must_use]
    pub fn case_identity(&self) -> Option<CaseIdentity> {
        let loaded = self.loaded.as_ref()?;
        Some(CaseIdentity {
            title: loaded.case.case_summary().title,
            case: loaded.case.case_ref(),
            signature_verified: loaded.case.signature_verified(),
            scope_note: self.permit.as_ref().and_then(|p| p.scope_note.clone()),
        })
    }

    // ---- queries ----------------------------------------------------------------------------

    /// Steps completed since the engine started.
    #[must_use]
    pub const fn tick_count(&self) -> u64 {
        self.tick
    }

    /// Sets the step counter (a replay starts at `session_start.start_tick`). Only before the
    /// first tick.
    pub fn set_tick_count(&mut self, tick: u64) {
        self.tick = tick.min(MAX_SAFE_INTEGER);
    }

    /// Supervisor state after the last tick.
    #[must_use]
    pub const fn supervisor_state(&self) -> SupervisorState {
        self.state
    }

    /// Active supervisor reasons after the last tick.
    #[must_use]
    pub fn supervisor_reasons(&self) -> &[SupervisorReason] {
        &self.reasons
    }

    /// Current and configured simulation quality.
    #[must_use]
    pub const fn quality(&self) -> (Quality, Quality) {
        (self.quality, self.configured_quality)
    }

    /// Identifier of the active session.
    #[must_use]
    pub fn session_id(&self) -> Option<SessionId> {
        self.session.as_ref().map(|s| s.id)
    }

    /// `state_hash` of the tissue (case with a simulation region).
    #[must_use]
    pub fn state_hash(&self) -> Option<Sha256Hex> {
        let t = self.loaded.as_ref()?.tissue.as_ref()?;
        Some(Sha256Hex::from_bytes(t.model.state_hash()))
    }

    /// Removed volume, mm³.
    #[must_use]
    pub fn removed_volume_mm3(&self) -> f64 {
        self.tissue()
            .map_or(0.0, |t| t.model.removed_volume() * 1.0e9)
    }

    /// Minimum residual thickness found by the last removal check, mm.
    #[must_use]
    pub const fn residual_thickness_mm(&self) -> Option<f64> {
        self.residual_mm
    }

    /// Pending risk events.
    #[must_use]
    pub fn pending_risks(&self) -> &[RiskEvent] {
        &self.pending_risks
    }

    /// The tissue model, read-only (tests and tools).
    #[must_use]
    pub fn tissue_model(&self) -> Option<&dyn TissueModel> {
        self.tissue().map(|t| &*t.model as &dyn TissueModel)
    }

    /// The scene, read-only.
    #[must_use]
    pub fn scene(&self) -> Option<&SceneState> {
        self.loaded.as_ref().map(|l| &l.scene)
    }

    /// The configuration in force.
    #[must_use]
    pub const fn config(&self) -> &RuntimeConfig {
        &self.config
    }

    fn tissue(&self) -> Option<&Tissue> {
        self.loaded.as_ref()?.tissue.as_ref()
    }

    // ---- the tick ---------------------------------------------------------------------------

    /// Runs one fixed step. Never panics on hostile inputs: invalid frames are rejected and
    /// counted, times that go back are treated as the previous time, invalid commands are
    /// rejected with a reason.
    pub fn tick(&mut self, inputs: TickInputs) -> TickOutputs {
        self.tick_observed(inputs, &mut |_| {})
    }

    /// [`Engine::tick`] that reports the phase boundaries of the tick to `observer`, so that
    /// a caller can timestamp them with its own clock (latency probes per stage). The
    /// observer only watches: the engine never reads what it does, and the outputs are
    /// identical to those of [`Engine::tick`].
    pub fn tick_observed(
        &mut self,
        inputs: TickInputs,
        observer: &mut dyn FnMut(TickPhase),
    ) -> TickOutputs {
        let tick = self.tick;
        self.cur_t_ns = inputs.t_ns.clamp(self.last_t_ns, MAX_SAFE_INTEGER);
        self.last_t_ns = self.cur_t_ns;
        if inputs.wall_time.is_some() {
            self.wall_time = inputs.wall_time;
        }
        if let Some(ms) = inputs.sim_step_time_ms {
            if ms.is_finite() && ms >= 0.0 {
                self.step_time_ms = ms.min(60_000.0);
            }
        }
        let mut out = TickOutputs {
            tick,
            ..TickOutputs::default()
        };
        if inputs.integrity_incident {
            self.integrity_incident = true;
        }

        // 1. Peripheral.
        if let Some(p) = inputs.peripheral {
            let effective = p.fail_safe();
            if effective != self.peripheral {
                self.peripheral = effective;
                self.log(
                    &mut out,
                    LogBody::InputPeripheral(InputPeripheral {
                        tick,
                        inputs: effective,
                    }),
                );
            }
        }

        // 2. Commands.
        let pedal = std::mem::take(&mut self.pending_pedal);
        for command in pedal {
            self.command(tick, CommandOrigin::Pedal, None, command, &mut out);
        }
        let session_id_hint = inputs.session_id;
        for c in inputs.commands {
            self.command_with_id(
                tick,
                c.origin,
                c.ref_seq,
                c.command,
                session_id_hint,
                &mut out,
            );
        }

        // 3. Simulation settings.
        for change in inputs.sim_config {
            self.apply_sim_config(tick, change, &mut out);
        }
        if self.session.is_some() {
            let grabbing = self.tissue().is_some_and(|t| t.model.grab_count() > 0);
            if let Some(decision) = self.governor.decide(
                tick,
                inputs.latency.as_ref(),
                self.quality,
                self.configured_quality,
                grabbing,
            ) {
                let (quality, cause) = match decision {
                    GovernorDecision::Degrade(q) => (q, SimConfigCause::LatencyDegrade),
                    GovernorDecision::Restore(q) => (q, SimConfigCause::LatencyRestore),
                };
                self.apply_sim_config(tick, SimConfigChange { quality, cause }, &mut out);
            }
        }

        // 4. Supervisor before the gestures.
        let pre_state = self.evaluate_state();

        // 5. Hands and gestures.
        let mut frames: Vec<(HandFrame, u64)> = Vec::new();
        let max_age_ns = u64::from(self.config.gesture.tracking.max_frame_age_ms) * 1_000_000;
        for f in inputs.hand_frames {
            let stale = f.frame.t_capture_ns > f.t_ingress_ns.saturating_add(max_age_ns)
                || f.t_ingress_ns.saturating_sub(f.frame.t_capture_ns) > max_age_ns;
            if stale || f.frame.validate().is_err() || f.t_ingress_ns > MAX_SAFE_INTEGER {
                out.rejected_frames += 1;
                continue;
            }
            frames.push((f.frame, f.t_ingress_ns));
        }
        let cap = self.config.inputs.max_hand_frames_per_tick as usize;
        if frames.len() > cap {
            let drop = frames.len() - cap;
            out.dropped_frames = u32::try_from(drop).unwrap_or(u32::MAX);
            frames.drain(..drop);
        }
        for (frame, _) in &frames {
            self.input_ref = Some(InputRef {
                frame_id: frame.frame_id,
                t_capture_ns: frame.t_capture_ns,
            });
            self.log(
                &mut out,
                LogBody::InputHands(InputHands {
                    tick,
                    frame: frame.clone(),
                }),
            );
        }
        let timed: Vec<TimedFrame<'_>> = frames
            .iter()
            .map(|(frame, t)| TimedFrame {
                frame,
                t_ingress_ns: *t,
            })
            .collect();
        let gate = RuntimeGate {
            session_active: self.session.is_some(),
            supervisor_allows: allows_interaction(pre_state),
            risk_pending: !self.pending_risks.is_empty(),
        };
        let step = {
            let proximity = self.loaded.as_ref().and_then(|l| {
                let t = l.tissue.as_ref()?;
                (l.scene.mode() == Mode::Rehearsal).then(|| TissueProximity {
                    tissue: &*t.model,
                    transform: l.scene.transform(),
                })
            });
            let input = StepInput {
                tick,
                frames: &timed,
                peripheral: self.peripheral,
                gate,
                proximity: proximity
                    .as_ref()
                    .map(|p| p as &dyn starkpel_gesture::ProximityQuery),
            };
            self.gesture.step(&input)
        };
        drop(timed);
        observer(TickPhase::GesturesDone);

        // 6. Actions.
        self.probe_warnings.clear();
        let interaction = self.interaction_enabled(pre_state);
        self.absorb(tick, step, interaction, &mut out);

        // 7. Supervisor after the gestures.
        if !self.peripheral.clutch_pressed {
            self.user_request = false;
            self.operator_handover = false;
            if self.tracking_lost.is_some() {
                self.tracking_lost = None;
            }
        }
        if let Some(hand) = self.tracking_lost {
            let recovered = match hand {
                Some(h) => self.gesture.tracking_state(h) != starkpel_gesture::TrackState::Lost,
                None => [Handedness::Left, Handedness::Right]
                    .iter()
                    .any(|&h| self.gesture.tracking_state(h) != starkpel_gesture::TrackState::Lost),
            };
            if recovered {
                self.tracking_lost = None;
            }
        }
        self.publish_state(tick, &mut out);

        // 8. Simulation or playback.
        let advances = supervisor::advances(self.state);
        if advances {
            if let Some(loaded) = self.loaded.as_mut() {
                match loaded.scene.mode() {
                    Mode::Function => loaded.scene.player_mut().tick(),
                    Mode::Rehearsal => {
                        if let Some(t) = loaded.tissue.as_mut() {
                            out.sim_stepped = true;
                            observer(TickPhase::SimStepStart);
                            let stepped = t.model.step();
                            observer(TickPhase::SimStepEnd);
                            if stepped.is_err() {
                                self.sim_unstable = true;
                                t.model.release_all_grabs();
                                t.grabs.clear();
                            }
                        }
                    }
                }
            }
            if self.sim_unstable && self.state != SupervisorState::Fault {
                let _ = self.gesture.cancel_all();
                self.publish_state(tick, &mut out);
            }
        }

        // 9. Warnings, state hash, frame.
        self.update_warnings(tick, &mut out);
        let completed = tick + 1;
        if self.session.is_some() && out.sim_stepped {
            let every = u64::from(self.config.recording.state_hash_every_ticks.max(1));
            if completed.is_multiple_of(every) {
                if let Some(body) = self.state_hash_record(completed) {
                    self.log(&mut out, body);
                }
            }
        }
        if completed.is_multiple_of(self.frame_every) {
            out.frame = self.build_frame(completed);
        }
        out.supervisor_state = Some(self.state);
        self.tick = completed.min(MAX_SAFE_INTEGER);
        // `TickOutputs::tick` is the counter after this tick: the same value as the frame's
        // `scene_state.tick`, so that the binary frames of the WebSocket (encoded with this
        // value) carry the tick of the `scene_state` they go with (ws-protocol §8).
        out.tick = self.tick;
        out
    }

    fn state_hash_record(&self, tick: u64) -> Option<LogBody> {
        let t = self.tissue()?;
        Some(LogBody::StateHash(StateHash {
            tick,
            sha256: Sha256Hex::from_bytes(t.model.state_hash()),
            particle_count: u32::try_from(t.model.node_count()).unwrap_or(u32::MAX),
            tet_count: u32::try_from(t.model.tet_count()).unwrap_or(u32::MAX),
            removed_tet_count: u32::try_from(t.model.removed_tet_count()).unwrap_or(u32::MAX),
            topology_version: t.model.surface_version(),
        }))
    }

    // ---- supervisor -------------------------------------------------------------------------

    fn conditions(&self) -> Conditions {
        let session = self.session.is_some();
        let c = Conditions {
            no_case_loaded: self.loaded.is_none(),
            no_session_permit: self.permit.is_none(),
            internal_error: self.internal_error,
            sim_unstable: self.sim_unstable,
            integrity_incident: self.integrity_incident,
            stop_asserted: self.peripheral.connected && self.peripheral.stop_asserted,
            peripheral_lost: !self.peripheral.connected,
            tracking_lost: self.tracking_lost.is_some(),
            user_request: self.user_request,
            operator_handover: self.operator_handover,
            latency_budget_exceeded: rank(self.quality) < rank(self.configured_quality),
        };
        if session {
            c
        } else {
            c.without_session_conditions()
        }
    }

    fn evaluate_state(&self) -> SupervisorState {
        state_for(&self.conditions(), self.session.is_some())
    }

    fn interaction_enabled(&self, state: SupervisorState) -> bool {
        self.session.is_some()
            && self.peripheral.connected
            && self.peripheral.clutch_pressed
            && !self.peripheral.stop_asserted
            && allows_interaction(state)
    }

    /// Recomputes the state; on a change writes the `supervisor` record and the event, and
    /// applies the entry effects (release grabs, cancel actions, freeze).
    fn publish_state(&mut self, tick: u64, out: &mut TickOutputs) {
        let c = self.conditions();
        let state = state_for(&c, self.session.is_some());
        let reasons = reasons_for(&c, state);
        if !allows_interaction(state) {
            self.release_grabs();
        }
        if state == self.state && reasons == self.reasons {
            return;
        }
        let from = self.state;
        self.state = state;
        self.reasons.clone_from(&reasons);
        if from == state {
            // Only the reasons changed: no transition.
            return;
        }
        let transition = SupervisorTransition {
            tick,
            from,
            to: state,
            reasons,
        };
        if state == SupervisorState::Fault || state == SupervisorState::Stopped {
            let step = self.gesture.cancel_all();
            self.absorb(tick, step, false, out);
        }
        self.log(out, LogBody::Supervisor(transition.clone()));
        out.events.push(WsEvent::SupervisorTransition(transition));
    }

    fn release_grabs(&mut self) {
        if let Some(t) = self.loaded.as_mut().and_then(|l| l.tissue.as_mut()) {
            if t.model.grab_count() > 0 {
                t.model.release_all_grabs();
            }
            t.grabs.clear();
        }
    }

    // ---- simulation settings ------------------------------------------------------------------

    fn apply_sim_config(&mut self, tick: u64, change: SimConfigChange, out: &mut TickOutputs) {
        let configured_changed = match change.cause {
            SimConfigCause::Shadow | SimConfigCause::Local => {
                let changed = self.configured_quality != change.quality;
                self.configured_quality = change.quality;
                self.governor.reset();
                changed
            }
            SimConfigCause::LatencyDegrade | SimConfigCause::LatencyRestore => false,
        };
        let current_changed = change.quality != self.quality;
        // A change of the configured quality alone (for example, the shadow asks for the
        // quality the governor already degraded to) is recorded too: it changes the supervisor
        // condition `latency_budget_exceeded`, and the replay rebuilds it from the log.
        if !current_changed && !configured_changed {
            return;
        }
        if current_changed {
            self.quality = change.quality;
            if let Some(t) = self.loaded.as_mut().and_then(|l| l.tissue.as_mut()) {
                t.model
                    .set_quality(supervisor::to_sim_quality(change.quality));
            }
        }
        self.log(
            out,
            LogBody::SimConfig(SimConfigRecord {
                tick,
                quality: change.quality,
                substeps: substeps(change.quality),
                cause: change.cause,
            }),
        );
    }

    // ---- records ----------------------------------------------------------------------------

    /// Appends a record to the session log (no-op without a session).
    fn log(&mut self, out: &mut TickOutputs, body: LogBody) {
        if self.session.is_none() {
            return;
        }
        if let Some(deferred) = self.deferred.as_mut() {
            deferred.push(body);
            return;
        }
        self.append(out, body);
    }

    /// Appends to the chain now (bypassing the deferral of command evaluation).
    fn append(&mut self, out: &mut TickOutputs, body: LogBody) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        match session.chain.append(self.cur_t_ns, body) {
            Ok(w) => out.records.push(w),
            Err(ChainWriteError::Contract(_) | ChainWriteError::Serialize(_)) => {
                self.internal_error = true;
            }
            Err(_) => self.integrity_incident = true,
        }
    }

    fn metric(
        &mut self,
        out: &mut TickOutputs,
        tick: u64,
        name: &str,
        value: f64,
        unit: MetricUnit,
        attrs: &[(&str, serde_json::Value)],
    ) {
        if !value.is_finite() || self.session.is_none() {
            return;
        }
        let sample = MetricSample {
            tick,
            name: name.to_owned(),
            value,
            unit,
            attrs: attrs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
        };
        self.log(out, LogBody::Metric(Metric::Sample(sample)));
    }

    // ---- gesture output -----------------------------------------------------------------------

    /// Applies one gesture-engine output: events, records, actions, targeting metrics.
    fn absorb(&mut self, tick: u64, step: StepOutput, interaction: bool, out: &mut TickOutputs) {
        for mut event in step.gesture_events {
            event.tick = event.tick.max(tick);
            self.log(out, LogBody::GestureEvent(GestureRecord { event }));
            out.events.push(WsEvent::Gesture { gesture: event });
        }
        for action in step.actions {
            self.apply_action(tick, action, interaction, out);
        }
        for record in step.targeting {
            for mut sample in record.to_metric_samples() {
                sample.tick = sample.tick.max(tick);
                self.log(out, LogBody::Metric(Metric::Sample(sample)));
            }
        }
    }

    fn can_remove(&self, tool: DestructiveTool, interaction: bool) -> bool {
        interaction
            && self.pending_risks.is_empty()
            && self.gesture.armed() == Some(tool)
            && self.loaded.as_ref().is_some_and(|l| {
                l.scene.mode() == Mode::Rehearsal
                    && l.scene.tool_armed()
                    && l.scene.tool() == Tool::from(tool)
                    && l.tissue.is_some()
            })
    }

    #[allow(clippy::too_many_lines)]
    fn apply_action(
        &mut self,
        tick: u64,
        action: Action,
        interaction: bool,
        out: &mut TickOutputs,
    ) {
        match action {
            Action::ModelManipulation {
                id,
                phase,
                transform,
                ..
            } => {
                let Some(loaded) = self.loaded.as_mut() else {
                    return;
                };
                let start = *self
                    .manipulation_start
                    .entry(id)
                    .or_insert_with(|| loaded.scene.transform().current());
                if !phase.is_end()
                    || matches!(
                        phase,
                        ActionPhase::End {
                            outcome: ActionOutcome::Committed,
                            ..
                        }
                    )
                {
                    let mut next = transform.after(&start);
                    next.scale = loaded.scene.transform().limits().clamp(next.scale);
                    let _ = loaded.scene.transform_mut().set(next);
                }
                if phase.is_end() {
                    self.manipulation_start.remove(&id);
                }
            }
            Action::ClipPlane {
                id, phase, plane, ..
            } => {
                let Some(loaded) = self.loaded.as_mut() else {
                    return;
                };
                if matches!(phase, ActionPhase::Begin) || !self.clip_start.contains_key(&id) {
                    self.clip_start
                        .entry(id)
                        .or_insert_with(|| loaded.scene.clip_plane().copied());
                }
                let _ = loaded
                    .scene
                    .set_clip_plane_table(plane.point(), plane.normal());
                if phase.is_end() {
                    if let Some(prev) = self.clip_start.remove(&id) {
                        self.push_undo(UndoEntry::Clip(prev));
                    }
                }
            }
            Action::TissueGrab {
                id,
                phase,
                anchor,
                target,
                ..
            } => {
                let radius = self.config.sim.grab_radius_m;
                let Some(loaded) = self.loaded.as_mut() else {
                    return;
                };
                if loaded.scene.mode() != Mode::Rehearsal {
                    return;
                }
                let tf = *loaded.scene.transform();
                let Some(t) = loaded.tissue.as_mut() else {
                    return;
                };
                match phase {
                    ActionPhase::Begin => {
                        if interaction {
                            let scale = tf.current().scale.max(f32::EPSILON);
                            if let Some(g) =
                                t.model.grab_begin(tf.table_to_case(anchor), radius / scale)
                            {
                                t.grabs.insert(id, g);
                            }
                        }
                    }
                    ActionPhase::Update => {
                        if let Some(&g) = t.grabs.get(&id) {
                            if !interaction
                                || t.model.grab_move(g, tf.table_to_case(target)).is_err()
                            {
                                t.model.grab_end(g);
                                t.grabs.remove(&id);
                            }
                        }
                    }
                    ActionPhase::End { .. } => {
                        if let Some(g) = t.grabs.remove(&id) {
                            t.model.grab_end(g);
                        }
                    }
                }
                let p = tf.table_to_case(target);
                self.landmark_probe(Probe::Point(p));
            }
            Action::ResectStroke { phase, capsule, .. } => {
                let Some(loaded) = self.loaded.as_ref() else {
                    return;
                };
                let tf = *loaded.scene.transform();
                let scale = tf.current().scale.max(f32::EPSILON);
                let (a, b) = (tf.table_to_case(capsule.a), tf.table_to_case(capsule.b));
                let r = capsule.radius_m / scale;
                self.landmark_probe(Probe::Capsule { a, b, radius: r });
                let commit = matches!(
                    phase,
                    ActionPhase::End {
                        outcome: ActionOutcome::Committed,
                        ..
                    }
                );
                if commit && self.can_remove(DestructiveTool::Resect, interaction) {
                    let region = Region::capsule(a, b, r);
                    if region.is_valid() {
                        self.remove(
                            tick,
                            DestructiveTool::Resect,
                            |m| m.resect(&region),
                            None,
                            out,
                        );
                    }
                }
            }
            Action::BladeSweep {
                id,
                phase,
                blade,
                swept,
                ..
            } => {
                let Some(loaded) = self.loaded.as_mut() else {
                    return;
                };
                let tf = *loaded.scene.transform();
                let (a, b) = (tf.table_to_case(blade.a), tf.table_to_case(blade.b));
                self.landmark_probe(Probe::Capsule { a, b, radius: 0.0 });
                if let Some(quad) = swept {
                    if self.can_remove(DestructiveTool::Incise, interaction) {
                        let c = quad.corners.map(|p| tf.table_to_case(p));
                        let sweep = BladeSweep::new(c[0], c[1], c[3], c[2]);
                        if sweep.is_valid() {
                            self.remove(
                                tick,
                                DestructiveTool::Incise,
                                |m| m.incise(&sweep),
                                Some(id),
                                out,
                            );
                        }
                    }
                }
                if phase.is_end() {
                    if let Some(t) = self.loaded.as_mut().and_then(|l| l.tissue.as_mut()) {
                        if let Some((snap, removed)) = t.incision_start.remove(&id) {
                            if removed {
                                self.push_undo(UndoEntry::Maneuver(Box::new(snap)));
                            }
                        }
                    }
                }
            }
            Action::PlaceMeasurePoint { point, .. } => self.place_measure_point(tick, point, out),
            Action::PlaceAnnotation { position, .. } => self.place_annotation(tick, position, out),
            Action::NextTool { next, .. } => {
                self.pending_pedal
                    .push(RuntimeCommand::SetTool { tool: next });
            }
            Action::ArmActiveTool { tool } => {
                self.pending_pedal.push(RuntimeCommand::ArmTool { tool });
            }
            Action::Arming(arming) => self.on_arming(tick, arming, out),
            Action::Halt { .. } => {
                if self.session.is_some() {
                    self.user_request = true;
                }
                self.release_grabs();
            }
            Action::TrackingLost { hand } => {
                if self.session.is_some() {
                    self.tracking_lost = Some(hand);
                }
                self.release_grabs();
            }
            Action::CancelAll { .. } => {
                self.release_grabs();
            }
        }
    }

    fn on_arming(&mut self, tick: u64, mut arming: ToolArming, out: &mut TickOutputs) {
        arming.tick = tick;
        if let Some(loaded) = self.loaded.as_mut() {
            if arming.armed {
                if loaded.scene.arm(arming.tool).is_err() {
                    // The scene disagrees (tool changed in between): undo the gesture arm.
                    let step = self.gesture.disarm(ArmingCause::ToolChanged);
                    drop(step);
                    return;
                }
            } else {
                loaded.scene.disarm();
            }
        }
        self.log(out, LogBody::ToolArming(arming));
        out.events.push(WsEvent::ToolArming(arming));
    }

    fn push_undo(&mut self, entry: UndoEntry) {
        self.undo.push_back(entry);
        let depth = self.config.recording.undo_depth.max(1) as usize;
        while self.undo.len() > depth {
            self.undo.pop_front();
        }
    }

    fn landmark_probe(&mut self, probe: Probe) {
        let Some(loaded) = self.loaded.as_ref() else {
            return;
        };
        if let Ok(hits) = loaded.case.landmarks().within(&probe, Margin::Uncertainty) {
            for h in hits {
                let l = &loaded.case.landmarks().as_slice()[h.index];
                if l.role == starkpel_core::manifest::LandmarkRole::RiskStructure
                    && !self.probe_warnings.contains(&h.index)
                {
                    self.probe_warnings.push(h.index);
                }
            }
        }
    }

    fn measure_context(&self, tick: u64) -> Option<MeasureContext> {
        let loaded = self.loaded.as_ref()?;
        Some(MeasureContext {
            mode: loaded.scene.mode(),
            phase: loaded.scene.player().phase(),
            topology_version: loaded
                .tissue
                .as_ref()
                .map_or(0, |t| t.model.surface_version()),
            tick,
        })
    }

    fn place_measure_point(&mut self, tick: u64, point: Vec3, out: &mut TickOutputs) {
        let Some(ctx) = self.measure_context(tick) else {
            return;
        };
        let Some(loaded) = self.loaded.as_mut() else {
            return;
        };
        let p = loaded.scene.transform().table_to_case(point);
        let Some(first) = self.measure_first.take() else {
            self.measure_first = Some(p);
            return;
        };
        if let Ok(id) = loaded.scene.add_distance(first, p, &ctx, None, None) {
            self.push_undo(UndoEntry::Measurement(id));
            self.record_measurement(id, starkpel_core::common::ChangeAction::Created, tick, out);
            self.axis_metric(tick, out);
        }
    }

    fn record_measurement(
        &mut self,
        id: u64,
        action: starkpel_core::common::ChangeAction,
        tick: u64,
        out: &mut TickOutputs,
    ) {
        let Some(m) = self
            .loaded
            .as_ref()
            .and_then(|l| l.scene.measurement(id))
            .cloned()
        else {
            return;
        };
        self.log(
            out,
            LogBody::Measurement(starkpel_core::session_log::MeasurementRecord {
                tick,
                action,
                measurement: m,
            }),
        );
    }

    fn place_annotation(&mut self, tick: u64, position: Vec3, out: &mut TickOutputs) {
        let Some(ctx) = self.measure_context(tick) else {
            return;
        };
        let Some(loaded) = self.loaded.as_mut() else {
            return;
        };
        let p = loaded.scene.transform().table_to_case(position);
        let label = format!("A{}", loaded.scene.annotations().len() + 1);
        if let Ok(id) = loaded.scene.add_annotation(
            starkpel_core::common::AnnotationKind::Marker,
            label,
            None,
            p,
            &[],
            &ctx,
        ) {
            self.push_undo(UndoEntry::Annotation(id));
            if let Some(a) = self
                .loaded
                .as_ref()
                .and_then(|l| l.scene.annotation(id))
                .cloned()
            {
                self.log(
                    out,
                    LogBody::Annotation(starkpel_core::session_log::AnnotationRecord {
                        tick,
                        action: starkpel_core::common::ChangeAction::Created,
                        annotation: a,
                    }),
                );
            }
        }
    }

    // ---- tissue removal ----------------------------------------------------------------------

    /// Runs a removal, then checks perforation, hard limits and the residual thickness.
    fn remove(
        &mut self,
        tick: u64,
        tool: DestructiveTool,
        op: impl FnOnce(&mut dyn TissueModel) -> starkpel_sim::RemovalReport,
        incision: Option<u64>,
        out: &mut TickOutputs,
    ) {
        let Some(t) = self.loaded.as_mut().and_then(|l| l.tissue.as_mut()) else {
            return;
        };
        let before = t.model.snapshot();
        let report = op(&mut *t.model);
        if report.tets_removed == 0 {
            return;
        }
        let after = t.model.snapshot();
        let n = t.model.tet_count();
        let was = starkpel_sim::unpack_bits(&before.removed_bitmap, n).unwrap_or_default();
        let now = starkpel_sim::unpack_bits(&after.removed_bitmap, n).unwrap_or_default();
        let new_tets: Vec<usize> = (0..n.min(was.len()).min(now.len()))
            .filter(|&i| now[i] && !was[i])
            .collect();
        match incision {
            Some(id) => {
                let entry = t.incision_start.entry(id).or_insert((before, false));
                entry.1 = true;
            }
            None => self.undo_push_maneuver(before),
        }
        self.after_topology_change(tick, out);
        self.check_risks(tick, tool, &new_tets, &now, out);
    }

    fn undo_push_maneuver(&mut self, before: Snapshot) {
        self.push_undo(UndoEntry::Maneuver(Box::new(before)));
    }

    fn check_risks(
        &mut self,
        tick: u64,
        tool: DestructiveTool,
        new_tets: &[usize],
        removed: &[bool],
        out: &mut TickOutputs,
    ) {
        let eps = self.config.sim.perforation_epsilon_m;
        let Some(loaded) = self.loaded.as_ref() else {
            return;
        };
        let Some(t) = loaded.tissue.as_ref() else {
            return;
        };
        let probes = t.geometry.probes(new_tets, removed);
        let perforating: Vec<Vec3> = probes
            .iter()
            .filter(|p| p.live_m <= eps)
            .map(|p| p.centroid)
            .collect();
        if let Some(min) = probes.iter().map(|p| p.live_m).reduce(f32::min) {
            self.residual_mm = Some(f64::from(min) * 1000.0);
        }
        let centroids: Vec<Vec3> = new_tets
            .iter()
            .filter_map(|&i| t.geometry.centroid(i))
            .collect();
        let hard = loaded.case.landmarks().hard_limits_hit(&centroids);
        // Minimum distance of the removed region to each risk structure.
        let mut mins: Vec<(String, f64)> = Vec::new();
        for l in loaded.case.landmarks().as_slice() {
            if l.role != starkpel_core::manifest::LandmarkRole::RiskStructure {
                continue;
            }
            let step = centroids
                .len()
                .div_ceil(crate::thickness::MAX_PROBES)
                .max(1);
            let d = centroids
                .iter()
                .step_by(step)
                .filter_map(|&c| {
                    loaded
                        .case
                        .landmarks()
                        .distance_to(l.id.as_str(), &Probe::Point(c))
                        .ok()
                })
                .map(|d| d.distance_m * 1000.0)
                .reduce(f64::min);
            if let Some(d) = d {
                mins.push((l.id.as_str().to_owned(), d));
            }
        }
        if !perforating.is_empty() {
            let region = region_of(&perforating);
            self.raise_risk(tick, RiskKind::Perforation, tool, region, None, out);
        }
        for id in hard {
            let region = region_of(&centroids);
            self.raise_risk(
                tick,
                RiskKind::HardLimitViolated,
                tool,
                region,
                Some(id),
                out,
            );
        }
        for (id, d) in mins {
            let e = self.landmark_min_mm.entry(id.clone()).or_insert(d);
            *e = e.min(d);
            self.metric(
                out,
                tick,
                "rehearsal.landmark_min_distance",
                d,
                MetricUnit::Mm,
                &[("landmark_id", serde_json::Value::String(id))],
            );
        }
        if let Some(r) = self.residual_mm {
            self.metric(
                out,
                tick,
                "rehearsal.residual_thickness",
                r,
                MetricUnit::Mm,
                &[],
            );
        }
    }

    fn raise_risk(
        &mut self,
        tick: u64,
        kind: RiskKind,
        tool: DestructiveTool,
        region: RiskRegion,
        landmark_id: Option<Slug>,
        out: &mut TickOutputs,
    ) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let risk = RiskEvent {
            risk_id: session.next_risk_id,
            kind,
            severity: RiskSeverity::High,
            tick,
            tool,
            region,
            landmark_id,
        };
        session.next_risk_id += 1;
        if self.pending_risks.len() >= 64 {
            // Bounded by the contract; removal is already blocked while any risk is pending.
            self.internal_error = true;
            return;
        }
        self.pending_risks.push(risk.clone());
        self.log(out, LogBody::RiskEvent(RiskRecord { risk: risk.clone() }));
        out.events.push(WsEvent::Risk {
            action: RiskAction::Raised,
            tick,
            risk,
            acknowledged_by: None,
        });
    }

    /// Derived state after any change of the removed set: stale measurements, the removed
    /// volume measurement and metric, the residual thickness along the user's axis.
    fn after_topology_change(&mut self, tick: u64, out: &mut TickOutputs) {
        let Some(ctx) = self.measure_context(tick) else {
            return;
        };
        let volume = self.removed_volume_mm3();
        let Some(loaded) = self.loaded.as_mut() else {
            return;
        };
        loaded
            .scene
            .mark_stale_before_topology(ctx.topology_version);
        let mut deleted = None;
        if let Some(id) = self.volume_measurement.take() {
            if let Ok(m) = loaded.scene.remove_measurement(id) {
                deleted = Some(m);
            }
        }
        if let Some(m) = deleted {
            self.log(
                out,
                LogBody::Measurement(starkpel_core::session_log::MeasurementRecord {
                    tick,
                    action: starkpel_core::common::ChangeAction::Deleted,
                    measurement: m,
                }),
            );
        }
        if volume > 0.0 {
            let Some(loaded) = self.loaded.as_mut() else {
                return;
            };
            if let Ok(id) =
                loaded
                    .scene
                    .add_volume(volume, &ctx, Some("removed volume".to_owned()), None)
            {
                self.volume_measurement = Some(id);
                self.record_measurement(
                    id,
                    starkpel_core::common::ChangeAction::Created,
                    tick,
                    out,
                );
            }
        }
        self.metric(
            out,
            tick,
            "rehearsal.removed_volume",
            volume,
            MetricUnit::Mm3,
            &[],
        );
        self.axis_metric(tick, out);
    }

    /// Residual thickness along the user's measurement axis: the last two-point distance
    /// measured in rehearsal, live tissue length on that segment in the rest configuration.
    fn axis_metric(&mut self, tick: u64, out: &mut TickOutputs) {
        let Some(loaded) = self.loaded.as_ref() else {
            return;
        };
        let Some(t) = loaded.tissue.as_ref() else {
            return;
        };
        let Some(m) = loaded.scene.measurements().iter().rev().find(|m| {
            m.kind == starkpel_core::common::MeasurementKind::Distance
                && m.mode == Mode::Rehearsal
                && m.points.len() == 2
        }) else {
            return;
        };
        let id = m.id;
        let (a, b) = (Vec3::from_array(m.points[0]), Vec3::from_array(m.points[1]));
        let removed =
            starkpel_sim::unpack_bits(&t.model.snapshot().removed_bitmap, t.model.tet_count())
                .unwrap_or_default();
        if let Some(len) = t.geometry.live_length_on_segment(a, b, &removed) {
            self.metric(
                out,
                tick,
                "rehearsal.axis_residual_thickness",
                f64::from(len) * 1000.0,
                MetricUnit::Mm,
                &[("measurement_id", serde_json::Value::from(id))],
            );
        }
    }

    /// Recomputes the residual thickness over every removed tetrahedron (after undo, reset or
    /// snapshot restore).
    fn recompute_residual(&mut self) {
        self.residual_mm = None;
        let Some(t) = self.tissue() else { return };
        let n = t.model.tet_count();
        let removed =
            starkpel_sim::unpack_bits(&t.model.snapshot().removed_bitmap, n).unwrap_or_default();
        let tets: Vec<usize> = (0..removed.len()).filter(|&i| removed[i]).collect();
        if tets.is_empty() {
            return;
        }
        let probes = t.geometry.probes(&tets, &removed);
        self.residual_mm = probes
            .iter()
            .map(|p| f64::from(p.live_m) * 1000.0)
            .reduce(f64::min);
    }

    // ---- warnings ---------------------------------------------------------------------------

    fn update_warnings(&mut self, tick: u64, out: &mut TickOutputs) {
        let c = self.conditions();
        let mut want: Vec<(WarningKey, WarningCode, Severity, String, Option<Slug>)> = Vec::new();
        if c.stop_asserted {
            want.push((
                WarningKey(W_STOP, None),
                WarningCode::StopAsserted,
                Severity::Critical,
                "Stop asserted: simulation and interaction frozen".into(),
                None,
            ));
        }
        if c.peripheral_lost {
            want.push((
                WarningKey(W_PERIPHERAL, None),
                WarningCode::PeripheralLost,
                Severity::Critical,
                "Peripheral lost: fail-safe state".into(),
                None,
            ));
        }
        if c.tracking_lost {
            want.push((
                WarningKey(W_TRACKING, None),
                WarningCode::TrackingLost,
                Severity::Warning,
                "Hand tracking lost".into(),
                None,
            ));
        }
        if c.latency_budget_exceeded {
            want.push((
                WarningKey(W_QUALITY, None),
                WarningCode::QualityDegraded,
                Severity::Warning,
                "Simulation quality lowered: latency budget exceeded".into(),
                None,
            ));
        }
        if c.sim_unstable {
            want.push((
                WarningKey(W_SIM, None),
                WarningCode::SimUnstable,
                Severity::Critical,
                "Simulation diverged: reset required".into(),
                None,
            ));
        }
        if c.integrity_incident {
            want.push((
                WarningKey(W_INTEGRITY, None),
                WarningCode::IntegrityIncident,
                Severity::Critical,
                "Integrity incident: the session record is not reliable".into(),
                None,
            ));
        }
        let threshold = self.loaded.as_ref().and_then(|l| {
            l.case
                .template()
                .warning_thresholds
                .min_residual_thickness_mm
        });
        if let (Some(th), Some(r)) = (threshold, self.residual_mm) {
            if r < th {
                want.push((
                    WarningKey(W_THICKNESS, None),
                    WarningCode::ResidualThicknessBelowThreshold,
                    Severity::Warning,
                    format!("Residual thickness {r:.1} mm below {th:.1} mm"),
                    None,
                ));
            }
        }
        if let Some(loaded) = self.loaded.as_ref() {
            for &i in &self.probe_warnings {
                if let Some(l) = loaded.case.landmarks().as_slice().get(i) {
                    want.push((
                        WarningKey(W_LANDMARK, Some(i)),
                        WarningCode::LandmarkMarginViolated,
                        Severity::Warning,
                        "Tool within the uncertainty margin of a risk structure".into(),
                        Some(l.id.clone()),
                    ));
                }
            }
        }
        let keys: Vec<WarningKey> = want.iter().map(|w| w.0).collect();
        let stale: Vec<WarningKey> = self
            .warnings
            .keys()
            .copied()
            .filter(|k| !keys.contains(k))
            .collect();
        for k in stale {
            if let Some(w) = self.warnings.remove(&k) {
                out.events.push(WsEvent::Warning {
                    action: RaisedCleared::Cleared,
                    warning: w,
                });
            }
        }
        for (k, code, severity, message, subject) in want {
            if self.warnings.contains_key(&k) {
                continue;
            }
            let w = Warning {
                code,
                severity,
                message,
                subject,
                since_tick: tick,
            };
            if w.validate().is_err() {
                continue;
            }
            out.events.push(WsEvent::Warning {
                action: RaisedCleared::Raised,
                warning: w.clone(),
            });
            self.warnings.insert(k, w);
        }
    }

    // ---- frame ------------------------------------------------------------------------------

    fn build_frame(&mut self, tick: u64) -> Option<Frame> {
        let dto = self.scene_state(tick);
        if dto.validate().is_err() {
            self.internal_error = true;
            return None;
        }
        self.frame += 1;
        let mut particles = None;
        let mut topology = None;
        if let Some(t) = self.loaded.as_mut().and_then(|l| l.tissue.as_mut()) {
            if dto.sim.active {
                let p: Vec<[f32; 3]> = t.model.positions().iter().map(|v| v.to_array()).collect();
                particles = Some(Arc::from(p));
                let v = t.model.surface_version();
                if t.sent_topology != Some(v) {
                    t.sent_topology = Some(v);
                    let idx: Vec<u32> = t
                        .model
                        .surface_triangles()
                        .iter()
                        .flatten()
                        .copied()
                        .collect();
                    topology = Some((v, Arc::from(idx)));
                }
            }
        }
        Some(Frame {
            scene_state: dto,
            particles,
            topology,
        })
    }

    /// The `scene_state` DTO for the current state.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn scene_state(&self, tick: u64) -> SceneStateDto {
        let session = self.session_status();
        let interaction = self.interaction_enabled(self.state);
        #[allow(clippy::cast_precision_loss)]
        let dt_ms = 1000.0 / f64::from(self.config.rates.tick_rate_hz.max(1));
        let mut dto = SceneStateDto {
            tick,
            frame: self.frame,
            mode: Mode::Function,
            tool: Tool::Navigate,
            tool_armed: false,
            playback: PlaybackState {
                playing: false,
                phase: 0.0,
                speed: 1.0,
                phase_count: 1,
            },
            supervisor: SupervisorStatus {
                state: self.state,
                reasons: self.reasons.clone(),
                quality: self.quality,
                configured_quality: self.configured_quality,
                interaction_enabled: interaction,
            },
            session,
            peripheral: self.peripheral,
            hands: self.gesture.filtered_hands(),
            gestures: self.gesture.active_gestures().into_iter().take(8).collect(),
            model_transform: Transform::DEFAULT_MODEL,
            clip_plane: None,
            measurements: Vec::new(),
            annotations: Vec::new(),
            sim: SimStatus {
                active: false,
                particle_count: 0,
                tet_count: 0,
                removed_tet_count: 0,
                topology_version: 0,
                removed_volume_mm3: 0.0,
                dt_ms,
                step_time_ms: self.step_time_ms,
                substeps: substeps(self.quality),
                grab_count: 0,
            },
            warnings: self.warnings.values().take(32).cloned().collect(),
            pending_risks: self.pending_risks.iter().take(64).cloned().collect(),
            recording: self.recording_status(),
            history: HistoryStatus {
                can_undo: self.session.is_some() && !self.undo.is_empty(),
                snapshots: Vec::new(),
            },
            input_ref: self.input_ref,
        };
        if let Some(loaded) = &self.loaded {
            if let Ok(pieces) = loaded.scene.to_pieces() {
                pieces.apply_to(&mut dto);
            }
            dto.history.snapshots = loaded.alternatives.snapshot_infos().unwrap_or_default();
            if let Some(t) = &loaded.tissue {
                dto.sim = SimStatus {
                    active: loaded.scene.mode() == Mode::Rehearsal,
                    particle_count: u32::try_from(t.model.node_count()).unwrap_or(u32::MAX),
                    tet_count: u32::try_from(t.model.tet_count()).unwrap_or(u32::MAX),
                    removed_tet_count: u32::try_from(t.model.removed_tet_count())
                        .unwrap_or(u32::MAX),
                    topology_version: t.model.surface_version(),
                    removed_volume_mm3: (t.model.removed_volume() * 1.0e9).max(0.0),
                    grab_count: u32::try_from(t.model.grab_count().min(2)).unwrap_or(2),
                    ..dto.sim
                };
            }
        }
        dto
    }

    fn session_status(&self) -> SessionStatus {
        if let Some(s) = &self.session {
            return SessionStatus {
                state: SessionState::Active,
                session_id: Some(s.id),
                ticket_id: s.permit.ticket_id,
                authorized_users: s.permit.authorized_users.clone(),
                scope_note: s.permit.scope_note.clone(),
                case_identity_confirmed: true,
                operator: self.operator.clone(),
                plan_baseline_submitted: s.plan_baseline,
                plan_final_submitted: s.plan_final,
            };
        }
        let Some(permit) = &self.permit else {
            return SessionStatus::NONE;
        };
        SessionStatus {
            state: SessionState::Authorized,
            session_id: None,
            ticket_id: permit.ticket_id,
            authorized_users: permit.authorized_users.clone(),
            scope_note: permit.scope_note.clone(),
            case_identity_confirmed: self.identity_confirmed,
            operator: self.operator.clone(),
            plan_baseline_submitted: false,
            plan_final_submitted: false,
        }
    }

    fn recording_status(&self) -> RecordingStatus {
        match self.session.as_ref().and_then(|s| s.take.as_ref()) {
            Some((id, label)) => RecordingStatus {
                active: true,
                take_id: Some(*id),
                label: label.clone(),
            },
            None => RecordingStatus::INACTIVE,
        }
    }

    // ---- session lifecycle helpers (used by the command module) -------------------------------

    fn clear_session_scratch(&mut self) {
        self.pending_risks.clear();
        self.undo.clear();
        self.manipulation_start.clear();
        self.clip_start.clear();
        self.measure_first = None;
        self.residual_mm = None;
        self.landmark_min_mm.clear();
        self.volume_measurement = None;
        self.user_request = false;
        self.operator_handover = false;
        self.tracking_lost = None;
        self.probe_warnings.clear();
        self.pending_pedal.clear();
    }

    fn derived_session_id(&mut self, tick: u64) -> SessionId {
        self.sessions_started += 1;
        let mut h = Sha256::new();
        h.update(self.identity.boot_id.as_bytes());
        h.update(tick.to_le_bytes());
        h.update(self.sessions_started.to_le_bytes());
        let digest = h.finalize();
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        SessionId::from_uuid(uuid::Builder::from_random_bytes(bytes).into_uuid())
    }

    fn summary(&self) -> AlternativeSummary {
        AlternativeSummary {
            removed_volume_mm3: self.removed_volume_mm3(),
            min_residual_thickness_mm: self.residual_mm,
            landmark_min_distances: self
                .landmark_min_mm
                .iter()
                .filter_map(|(id, d)| {
                    Some(LandmarkMinDistance {
                        landmark_id: Slug::new(id.as_str()).ok()?,
                        distance_mm: *d,
                    })
                })
                .collect(),
        }
    }
}

fn region_of(points: &[Vec3]) -> RiskRegion {
    #[allow(clippy::cast_precision_loss)]
    let n = points.len().max(1) as f32;
    let center = points.iter().copied().sum::<Vec3>() / n;
    let radius = points
        .iter()
        .map(|p| p.distance(center))
        .fold(0.0f32, f32::max)
        .clamp(1.0e-3, 10.0);
    RiskRegion {
        center: center.to_array(),
        radius_m: radius,
    }
}

mod commands;
