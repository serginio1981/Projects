//! Single-threaded runner: adapters + engine + recorder + latency probes, with an injected
//! clock. Tests and the headless mode drive it tick by tick; part B wraps it with the real
//! loop (fixed period, overrun handling) and the network adapters.

use std::sync::Arc;

use starkpel_core::common::{LatencyStage, SessionEndReason};
use starkpel_core::time::Clock;

use crate::adapters::{FrameOutput, TickSource};
use crate::engine::{Engine, TickPhase};
use crate::inputs::TickOutputs;
use crate::latency::LatencyProbes;
use crate::recorder::{RecorderError, SessionRecorder};

/// What one runner step did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StepReport {
    /// Step counter value of the tick that ran.
    pub tick: u64,
    /// Engine compute time of the tick, nanoseconds (runner clock).
    pub compute_ns: u64,
    /// The tick took longer than its period.
    pub overrun: bool,
    /// A frame was emitted.
    pub frame: bool,
    /// The recorder failed in this step (the next tick raises `integrity_incident`).
    pub recorder_error: Option<String>,
}

/// Runner-clock timestamps of the phase boundaries of one tick.
#[derive(Default)]
struct PhaseMarks {
    gestures: Option<u64>,
    sim_start: Option<u64>,
    sim_end: Option<u64>,
}

/// The runner.
pub struct Runner {
    engine: Engine,
    input: Box<dyn TickSource>,
    output: Box<dyn FrameOutput>,
    recorder: Option<SessionRecorder>,
    clock: Arc<dyn Clock>,
    probes: LatencyProbes,
    period_ns: u64,
    integrity_pending: bool,
    last_step_ms: Option<f64>,
    /// Capture and ingress times of hand frames not yet shown in an emitted frame.
    unshown: Vec<(u64, u64)>,
}

/// Bound of `Runner::unshown` (frames are emitted every few ticks; the bound only matters if
/// emission stops, and then the spans are not meaningful anyway).
const MAX_UNSHOWN: usize = 64;

impl Runner {
    /// A runner over an engine. Without a recorder nothing is written to disk.
    #[must_use]
    pub fn new(
        engine: Engine,
        input: Box<dyn TickSource>,
        output: Box<dyn FrameOutput>,
        recorder: Option<SessionRecorder>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let cfg = engine.config();
        let probes = LatencyProbes::new(&cfg.latency, &cfg.degrade);
        let period_ns = 1_000_000_000 / u64::from(cfg.rates.tick_rate_hz.max(1));
        Self {
            engine,
            input,
            output,
            recorder,
            clock,
            probes,
            period_ns,
            integrity_pending: false,
            last_step_ms: None,
            unshown: Vec::new(),
        }
    }

    /// Runs one tick: poll inputs, tick the engine, record, emit, measure.
    pub fn step(&mut self) -> StepReport {
        let tick = self.engine.tick_count();
        let t_start = self.clock.now().0;
        let mut inputs = self.input.poll(tick, t_start);
        inputs.t_ns = t_start;
        inputs.latency = Some(self.probes.observation(tick));
        inputs.integrity_incident |= self.integrity_pending;
        inputs.sim_step_time_ms = self.last_step_ms;
        let ingress: Vec<(u64, u64)> = inputs
            .hand_frames
            .iter()
            .map(|f| (f.frame.t_capture_ns, f.t_ingress_ns))
            .collect();
        for &(capture, ingress) in &ingress {
            self.probes.record(
                LatencyStage::CaptureToIngress,
                ingress.saturating_sub(capture),
                t_start,
            );
        }
        // Phase marks, timestamped with the runner clock (the engine never reads it).
        let mut marks = PhaseMarks::default();
        let clock = Arc::clone(&self.clock);
        let outputs: TickOutputs = self.engine.tick_observed(inputs, &mut |phase| {
            let now = clock.now().0;
            match phase {
                TickPhase::GesturesDone => marks.gestures = Some(now),
                TickPhase::SimStepStart => marks.sim_start = Some(now),
                TickPhase::SimStepEnd => marks.sim_end = Some(now),
            }
        });
        let t_end = self.clock.now().0;
        let compute = t_end.saturating_sub(t_start);
        self.probes.record_tick_compute(tick, compute, t_end);
        if let Some(g) = marks.gestures {
            for &(_, ingress) in &ingress {
                self.probes.record(
                    LatencyStage::IngressToGesture,
                    g.saturating_sub(ingress),
                    t_end,
                );
            }
        }
        if let (Some(start), Some(end)) = (marks.sim_start, marks.sim_end) {
            let step = end.saturating_sub(start);
            self.probes.record(LatencyStage::SimStep, step, t_end);
            #[allow(clippy::cast_precision_loss)]
            let ms = step as f64 / 1.0e6;
            self.last_step_ms = Some(ms);
            if let Some(g) = marks.gestures {
                self.probes.record(
                    LatencyStage::GestureToSimStepEnd,
                    end.saturating_sub(g),
                    t_end,
                );
            }
        }
        let overrun = compute > self.period_ns;
        if overrun {
            self.probes.note_tick_overrun();
        }
        let mut report = StepReport {
            tick,
            compute_ns: compute,
            overrun,
            frame: outputs.frame.is_some(),
            recorder_error: None,
        };
        if let Some(rec) = self.recorder.as_mut() {
            if let Err(e) = rec.write(&outputs, t_end) {
                self.integrity_pending = true;
                report.recorder_error = Some(e.to_string());
            }
        }
        self.output.emit(&outputs);
        let t_emit = self.clock.now().0;
        if outputs.frame.is_some() {
            self.probes.note_frame_emitted();
            if let Some(end) = marks.sim_end {
                self.probes.record(
                    LatencyStage::SimStepEndToFrameEmit,
                    t_emit.saturating_sub(end),
                    t_emit,
                );
            }
            // Frames consumed since the previous emitted frame are first shown by this one
            // (hand frames and scene frames need not fall on the same ticks).
            for &(capture, ingress) in self.unshown.iter().chain(ingress.iter()) {
                self.probes
                    .record_runtime_span(tick, t_emit.saturating_sub(ingress), t_emit);
                self.probes.record(
                    LatencyStage::CaptureToFrameEmit,
                    t_emit.saturating_sub(capture),
                    t_emit,
                );
            }
        }
        if outputs.frame.is_some() {
            self.unshown.clear();
        } else if self.unshown.len() + ingress.len() <= MAX_UNSHOWN {
            self.unshown.extend_from_slice(&ingress);
        }
        if outputs.session_ended.is_some() {
            self.integrity_pending = false;
        }
        report
    }

    /// Ends the active session with `reason` (for example `shutdown` before the process
    /// exits): the engine's closing records are written by the recorder and emitted like a
    /// tick's. Without an active session nothing is written.
    pub fn end_session(&mut self, reason: SessionEndReason) -> StepReport {
        let tick = self.engine.tick_count();
        let now = self.clock.now().0;
        let outputs = self.engine.end_session(now, reason);
        let mut report = StepReport {
            tick,
            ..StepReport::default()
        };
        if let Some(rec) = self.recorder.as_mut() {
            if let Err(e) = rec.write(&outputs, now) {
                self.integrity_pending = true;
                report.recorder_error = Some(e.to_string());
            }
        }
        self.output.emit(&outputs);
        if outputs.session_ended.is_some() {
            self.integrity_pending = false;
        }
        report
    }

    /// Runs `n` ticks.
    pub fn run_ticks(&mut self, n: u64) -> Vec<StepReport> {
        (0..n).map(|_| self.step()).collect()
    }

    /// Runs until the input source is finished (at most `max_ticks`).
    pub fn run_until_finished(&mut self, max_ticks: u64) -> u64 {
        let mut ran = 0;
        while ran < max_ticks && !self.input.finished(self.engine.tick_count()) {
            self.step();
            ran += 1;
        }
        ran
    }

    /// Flushes and closes the recorder.
    ///
    /// # Errors
    /// The recorder's sync error.
    pub fn close(&mut self) -> Result<(), RecorderError> {
        match self.recorder.as_mut() {
            Some(r) => r.close(),
            None => Ok(()),
        }
    }

    /// The engine.
    #[must_use]
    pub const fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The engine, mutable (case loading, permits).
    pub fn engine_mut(&mut self) -> &mut Engine {
        &mut self.engine
    }

    /// The latency probes (for `latency_report` and telemetry).
    #[must_use]
    pub const fn probes(&self) -> &LatencyProbes {
        &self.probes
    }

    /// The output adapter.
    #[must_use]
    pub fn output(&self) -> &dyn FrameOutput {
        &*self.output
    }

    /// Replaces the input source (for example, a new script).
    pub fn set_input(&mut self, input: Box<dyn TickSource>) {
        self.input = input;
    }
}
