//! `bench`: runs the real-time thread for a few seconds on the monotonic clock with a
//! synthetic load (a session in rehearsal mode with the retract tool, a hand alternating
//! pinch and point at 59.5 Hz through Q1, the peripheral connected with the clutch held through
//! S2, sessions recorded to a temporary directory) and reports the per-stage latency
//! percentiles of the probes and the counters of the loop (lost ticks, overruns).
//!
//! The numbers are measurements of the machine that runs the command; nothing here is a
//! target.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::{Quat, Vec3};
use serde::Serialize;
use starkpel_core::command::RuntimeCommand;
use starkpel_core::common::{
    CommandOrigin, CommandStatus, LatencyStageSummary, Mode, SupervisorState, Tool,
};
use starkpel_core::hand::{HandFrame, Handedness};
use starkpel_core::ids::{CanonicalUuid, Slug};
use starkpel_core::peripheral::PeripheralInputs;
use starkpel_core::synth_hand::{PoseKind, SynthHand};
use starkpel_core::time::{Clock, SystemClock};
use starkpel_core::ws::WsEvent;
use starkpel_scene::CaseData;

use crate::config::RuntimeConfig;
use crate::engine::SessionPermit;
use crate::inputs::{CommandInput, IngressFrame};

use super::headless::{headless_users, offline_identity};
use super::hub::{Hub, OutItem};
use super::queues::{HandQueue, PeripheralMailbox, RtStats, RtStatsSnapshot};
use super::recorder_thread::{self, RecorderStats};
use super::rt::{self, RtControl, RtSetup, RtWiring};

/// Longest bench (the latency window of the probes is at most 60 s).
pub const MAX_BENCH_SECONDS: u32 = 60;

/// Result of [`run_bench`].
#[derive(Debug, Clone, Serialize)]
pub struct BenchReport {
    /// Seconds requested.
    pub seconds: u32,
    /// Wall time of the measured run, milliseconds.
    pub wall_ms: u64,
    /// Tick rate.
    pub tick_rate_hz: u32,
    /// Ticks run during the measured seconds (after the session was opened).
    pub ticks: u64,
    /// Ticks the schedule should have run in `wall_ms`.
    pub ticks_expected: u64,
    /// Ticks given up by the late-loop policy during the measured seconds.
    pub ticks_lost: u64,
    /// Late steps run back to back.
    pub catchup_steps: u64,
    /// Ticks whose compute time exceeded the period.
    pub overruns: u64,
    /// Longest compute time of one tick since the loop started, microseconds.
    pub max_compute_us: u64,
    /// Frames produced.
    pub frames: u64,
    /// Hand frames pushed by the synthetic source.
    pub hand_frames_sent: u64,
    /// Supervisor state at the end.
    pub final_state: String,
    /// Commands of the synthetic load that the engine rejected (`name: reason`); empty when
    /// the load ran as intended.
    pub commands_rejected: Vec<String>,
    /// Supervisor transitions to `degraded` (the latency policy lowered the quality).
    pub degradations: u64,
    /// Per-stage summaries over the run (window of `seconds`).
    pub stages: Vec<LatencyStageSummary>,
    /// Logical CPUs of this machine.
    pub cpus: usize,
}

/// Why the bench could not run.
#[derive(Debug, thiserror::Error)]
pub enum BenchError {
    /// Out of range.
    #[error("--seconds must be 1 to {MAX_BENCH_SECONDS}")]
    Seconds,
    /// The loop did not start.
    #[error("real-time loop: {0}")]
    Rt(#[from] rt::RtStartError),
    /// The temporary directory.
    #[error("temporary directory: {0}")]
    Io(#[from] std::io::Error),
}

fn command(c: RuntimeCommand) -> (CommandInput, Option<u64>) {
    (CommandInput::new(CommandOrigin::Local, c), None)
}

/// Runs the bench. Blocks the calling thread for about `seconds`.
///
/// # Errors
/// See [`BenchError`].
#[allow(clippy::too_many_lines)]
pub fn run_bench(
    mut config: RuntimeConfig,
    case: Arc<CaseData>,
    seconds: u32,
) -> Result<BenchReport, BenchError> {
    if !(1..=MAX_BENCH_SECONDS).contains(&seconds) {
        return Err(BenchError::Seconds);
    }
    let sessions_dir: PathBuf =
        std::env::temp_dir().join(format!("starkpel-bench-{}", CanonicalUuid::random()));
    std::fs::create_dir_all(&sessions_dir)?;
    config.paths.sessions_dir.clone_from(&sessions_dir);
    config.latency.report_window_ms = seconds * 1000;
    let users = headless_users(&config);
    let tick_rate = config.rates.tick_rate_hz;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let stats = Arc::new(RtStats::default());
    let hands = Arc::new(HandQueue::new(8));
    let mailbox = Arc::new(PeripheralMailbox::new(config.inputs.peripheral_timeout_ms));
    let (cmd_tx, cmd_rx) = std::sync::mpsc::sync_channel(64);
    let (ctl_tx, ctl_rx) = std::sync::mpsc::sync_channel(16);
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel(1024);
    let hub = Arc::new(Hub::new());
    // The fan-out, on a plain thread (no clients: it only keeps the latest reports and the
    // rejected commands).
    let fanout = {
        let hub = Arc::clone(&hub);
        std::thread::Builder::new()
            .name("bench-fanout".to_owned())
            .spawn(move || {
                let mut rejected = Vec::new();
                let mut degradations = 0u64;
                while let Some(item) = out_rx.blocking_recv() {
                    if let OutItem::Tick(t) = &item {
                        for (event, _) in &t.events {
                            match event {
                                WsEvent::CommandResult(r)
                                    if r.status == CommandStatus::Rejected =>
                                {
                                    let reason = r.reason.map_or("-", |x| x.as_str());
                                    rejected.push(format!("{}: {reason}", r.name.as_str()));
                                }
                                WsEvent::SupervisorTransition(tr)
                                    if tr.to == SupervisorState::Degraded =>
                                {
                                    degradations += 1;
                                }
                                _ => {}
                            }
                        }
                    }
                    hub.publish(item);
                }
                (rejected, degradations)
            })?
    };
    let (sink, recorder) =
        recorder_thread::spawn(sessions_dir.clone(), Arc::new(RecorderStats::default()))?;
    let setup = RtSetup {
        config: config.clone(),
        identity: offline_identity(),
        case: Some(Arc::clone(&case)),
        permit: Some(SessionPermit {
            ticket_id: None,
            authorized_users: users.clone(),
            scope_note: Some("Bench run without a rehearsal ticket".to_owned()),
        }),
        sink: Some(Box::new(sink)),
    };
    let wiring = RtWiring {
        clock: Arc::clone(&clock),
        stats: Arc::clone(&stats),
        hands: Arc::clone(&hands),
        peripheral: Arc::clone(&mailbox),
        commands: cmd_rx,
        control: ctl_rx,
        out: out_tx,
        host_state: Arc::new(AtomicU8::new(0)),
        max_catchup_steps: 2,
    };
    let thread = rt::spawn(setup, wiring)?;

    // Synthetic hand source not synchronised with the tick: 59.5 Hz, so its phase relative to
    // the tick sweeps a whole tick period every second (docs/07, 3.3: uniform alignment
    // wait). Pinch and point in turns of half a second (an open palm would be the halt
    // gesture), moving on a circle of 1 cm around a point in front of the viewer.
    let stop = Arc::new(AtomicBool::new(false));
    let feeder = {
        let stop = Arc::clone(&stop);
        let hands = Arc::clone(&hands);
        let mailbox = Arc::clone(&mailbox);
        let clock = Arc::clone(&clock);
        std::thread::Builder::new()
            .name("bench-hands".to_owned())
            .spawn(move || {
                let source = Slug::new("bench.synthetic")
                    .unwrap_or_else(|_| unreachable!("valid slug literal"));
                let synth = SynthHand::embedded();
                let mut k: u64 = 0;
                let period = Duration::from_nanos(16_806_723);
                let start = Instant::now();
                while !stop.load(Ordering::Relaxed) {
                    let now = clock.now().0;
                    #[allow(clippy::cast_precision_loss)]
                    let phase = k as f32 / 60.0;
                    let center = Vec3::new(0.0, 0.25, 0.10);
                    let p = center + Vec3::new(phase.cos() * 0.01, 0.0, phase.sin() * 0.01);
                    let kind = if (k / 30).is_multiple_of(2) {
                        PoseKind::Pinch
                    } else {
                        PoseKind::Point
                    };
                    let hand = synth.pose(kind, Handedness::Right, p, Quat::IDENTITY);
                    hands.push(IngressFrame {
                        frame: HandFrame {
                            frame_id: k,
                            // No sensor: captured at the instant it enters Q1, so
                            // `capture_to_ingress` is 0 by construction.
                            t_capture_ns: now,
                            source: source.clone(),
                            hands: vec![hand],
                        },
                        t_ingress_ns: now,
                    });
                    mailbox.update(
                        PeripheralInputs {
                            connected: true,
                            clutch_pressed: true,
                            stop_asserted: false,
                            aux_pressed: false,
                        },
                        (false, false),
                        now,
                    );
                    k += 1;
                    let next = start + period * u32::try_from(k).unwrap_or(u32::MAX);
                    if let Some(wait) = next.checked_duration_since(Instant::now()) {
                        std::thread::sleep(wait);
                    }
                }
                k
            })?
    };

    // Open a session in rehearsal mode with the retract tool, once the loop has seen the
    // peripheral connected (with it lost, the supervisor blocks the mode change).
    let operator = users
        .first()
        .map(|u| u.user_id.clone())
        .unwrap_or_else(|| unreachable!("headless_users is never empty"));
    std::thread::sleep(Duration::from_millis(100));
    for c in [
        RuntimeCommand::ConfirmCaseIdentity(case.case_ref()),
        RuntimeCommand::SetOperator { user_id: operator },
        RuntimeCommand::StartSession {},
    ] {
        let _ = cmd_tx.send(command(c));
    }
    std::thread::sleep(Duration::from_millis(100));
    for c in [
        RuntimeCommand::SetMode {
            mode: Mode::Rehearsal,
        },
        RuntimeCommand::SetTool {
            tool: Tool::Retract,
        },
    ] {
        let _ = cmd_tx.send(command(c));
    }
    std::thread::sleep(Duration::from_millis(100));

    let before: RtStatsSnapshot = stats.snapshot();
    let started = Instant::now();
    std::thread::sleep(Duration::from_secs(u64::from(seconds)));
    let wall = started.elapsed();
    stop.store(true, Ordering::Relaxed);
    let hand_frames_sent = feeder.join().unwrap_or(0);
    let _ = ctl_tx.send(RtControl::Shutdown);
    let _ = thread.join();
    let _ = recorder.join();
    let (commands_rejected, degradations) = fanout.join().unwrap_or_default();
    let snap: RtStatsSnapshot = stats.snapshot();
    let stages = hub.latest_latency().map(|r| r.stages).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&sessions_dir);
    let wall_ns = u64::try_from(wall.as_nanos()).unwrap_or(u64::MAX);
    Ok(BenchReport {
        seconds,
        wall_ms: wall_ns / 1_000_000,
        tick_rate_hz: tick_rate,
        ticks: snap.ticks.saturating_sub(before.ticks),
        ticks_expected: wall_ns / (1_000_000_000 / u64::from(tick_rate.max(1))),
        ticks_lost: snap.ticks_lost.saturating_sub(before.ticks_lost),
        catchup_steps: snap.catchup_steps.saturating_sub(before.catchup_steps),
        overruns: snap.overruns.saturating_sub(before.overruns),
        max_compute_us: snap.max_compute_ns / 1000,
        frames: snap.frames.saturating_sub(before.frames),
        hand_frames_sent,
        final_state: stats.supervisor().as_str().to_owned(),
        commands_rejected,
        degradations,
        stages,
        cpus: std::thread::available_parallelism().map_or(0, std::num::NonZeroUsize::get),
    })
}

/// The report as a Markdown table (for the README).
#[must_use]
pub fn markdown_table(report: &BenchReport) -> String {
    let mut out = String::from(
        "| etapa | n | p50 (µs) | p95 (µs) | p99 (µs) | máx (µs) |\n|---|---:|---:|---:|---:|---:|\n",
    );
    for s in &report.stages {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            s.stage, s.count, s.p50_us, s.p95_us, s.p99_us, s.max_us
        ));
    }
    out.push_str(&format!(
        "\nticks: {} de {} esperados; perdidos: {}; pasos de recuperación: {}; overruns: {}; cómputo máximo de un tick: {} µs; frames: {}; degradaciones de calidad: {}; estado final: {}\n",
        report.ticks,
        report.ticks_expected,
        report.ticks_lost,
        report.catchup_steps,
        report.overruns,
        report.max_compute_us,
        report.frames,
        report.degradations,
        report.final_state,
    ));
    out
}
