//! Integration traits between the agent and the table runtime, with simulated implementations
//! for tests and for running the agent without a runtime.
//!
//! All traits are synchronous and take `&self`; the agent calls the potentially slow ones
//! (`run_self_test`, `collect_diagnostics`, `pending`) from a blocking task, so an
//! implementation may block briefly or forward the request over a channel.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use starkpel_core::common::{CaseRef, RuntimeState};
use starkpel_core::ids::{Semver, SessionId};
use starkpel_core::mqtt::{
    PeripheralMetrics, ReportedPeripheral, ReportedRuntime, RuntimeMetrics, SelfTest, ShadowSim,
    ShadowTelemetry, SystemMetrics, TelemetryLatency, TrackingMetrics,
};
use thiserror::Error;

/// The runtime refused the desired settings (`desired_error.code = apply_failed`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct ApplyRejected(pub String);

/// Applies the settings of the device shadow to the runtime.
pub trait ShadowApplier: Send + Sync {
    /// Puts `sim.quality` and `telemetry.period_s` into effect, or refuses them as a whole.
    fn apply(&self, sim: &ShadowSim, telemetry: &ShadowTelemetry) -> Result<(), ApplyRejected>;
}

/// Health of the runtime at one instant.
#[derive(Debug, Clone, PartialEq)]
pub struct HealthSnapshot {
    /// Host metrics.
    pub system: SystemMetrics,
    /// Runtime counters.
    pub runtime: RuntimeMetrics,
    /// Hand tracking counters.
    pub tracking: TrackingMetrics,
    /// Peripheral link counters.
    pub peripheral: PeripheralMetrics,
    /// `reported.peripheral`.
    pub reported_peripheral: ReportedPeripheral,
    /// `reported.runtime`; `session_id` set means a rehearsal session is active.
    pub reported_runtime: ReportedRuntime,
    /// Size of the file system that holds the agent data (`reported.storage.total_bytes`).
    pub disk_total_bytes: u64,
    /// Free space on it (`reported.storage.free_bytes`).
    pub disk_free_bytes: u64,
}

impl HealthSnapshot {
    /// The active session and its case, if any.
    #[must_use]
    pub fn active_session(&self) -> Option<(SessionId, Option<CaseRef>)> {
        self.reported_runtime
            .session_id
            .map(|id| (id, self.reported_runtime.active_case))
    }
}

/// Source of health metrics and latency summaries.
pub trait TelemetrySource: Send + Sync {
    /// Current health.
    fn health(&self) -> HealthSnapshot;
    /// Latency summary of the last window, or `None` when there is nothing to report.
    fn latency(&self) -> Option<TelemetryLatency>;
}

/// Result of one self-test check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfTestOutcome {
    /// Check that ran.
    pub test: SelfTest,
    /// Passed or failed.
    pub passed: bool,
    /// Short detail for the log.
    pub detail: String,
}

/// Executes commands that need the runtime.
pub trait CommandHandler: Send + Sync {
    /// Runs the requested checks, one outcome per test.
    fn run_self_test(&self, tests: &[SelfTest]) -> Vec<SelfTestOutcome>;
    /// Builds a diagnostic archive of at most `max_bytes`. It must never contain session logs
    /// or case data (`mqtt-topics.md`, section 9.2).
    fn collect_diagnostics(&self, include_logs: bool, max_bytes: u32) -> Result<Vec<u8>, String>;
}

/// A finished session log waiting to be uploaded to the control plane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSessionLog {
    /// Session.
    pub session_id: SessionId,
    /// File with the complete log.
    pub path: PathBuf,
}

/// Finished session logs. The agent never deletes them: it only reports a confirmed upload.
pub trait SessionSource: Send + Sync {
    /// Logs not yet confirmed as uploaded, oldest first.
    fn pending(&self) -> Vec<PendingSessionLog>;
    /// The control plane confirmed the upload of this log.
    fn mark_uploaded(&self, session_id: &SessionId) -> Result<(), String>;
}

/// Simulated runtime: records applied settings, reports configurable health, answers
/// commands, and can be told to refuse settings or fail checks.
#[derive(Debug)]
pub struct SimRuntime {
    inner: Mutex<SimState>,
}

#[derive(Debug, Clone)]
struct SimState {
    applied: Vec<(ShadowSim, ShadowTelemetry)>,
    refuse_apply: Option<String>,
    failing_tests: Vec<SelfTest>,
    session: Option<(SessionId, Option<CaseRef>)>,
    self_test_runs: u32,
    diagnostics_runs: u32,
    latency: Option<TelemetryLatency>,
    version: Semver,
}

impl SimRuntime {
    /// A healthy idle runtime reporting `version`.
    #[must_use]
    pub fn new(version: Semver) -> Self {
        Self {
            inner: Mutex::new(SimState {
                applied: Vec::new(),
                refuse_apply: None,
                failing_tests: Vec::new(),
                session: None,
                self_test_runs: 0,
                diagnostics_runs: 0,
                latency: None,
                version,
            }),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut SimState) -> R) -> R {
        // A poisoned lock only means another test thread panicked; the data is still usable.
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut guard)
    }

    /// Makes the next `apply` calls fail with `reason` (`None` accepts again).
    pub fn refuse_apply(&self, reason: Option<&str>) {
        self.with(|s| s.refuse_apply = reason.map(str::to_owned));
    }

    /// Checks that will fail.
    pub fn fail_tests(&self, tests: &[SelfTest]) {
        self.with(|s| s.failing_tests = tests.to_vec());
    }

    /// Starts (`Some`) or ends (`None`) a simulated rehearsal session.
    pub fn set_session(&self, session: Option<(SessionId, Option<CaseRef>)>) {
        self.with(|s| s.session = session);
    }

    /// Latency summary returned by [`TelemetrySource::latency`].
    pub fn set_latency(&self, latency: Option<TelemetryLatency>) {
        self.with(|s| s.latency = latency);
    }

    /// Settings applied so far.
    #[must_use]
    pub fn applied(&self) -> Vec<(ShadowSim, ShadowTelemetry)> {
        self.with(|s| s.applied.clone())
    }

    /// How many times `run_self_test` ran.
    #[must_use]
    pub fn self_test_runs(&self) -> u32 {
        self.with(|s| s.self_test_runs)
    }

    /// How many times `collect_diagnostics` ran.
    #[must_use]
    pub fn diagnostics_runs(&self) -> u32 {
        self.with(|s| s.diagnostics_runs)
    }
}

impl ShadowApplier for SimRuntime {
    fn apply(&self, sim: &ShadowSim, telemetry: &ShadowTelemetry) -> Result<(), ApplyRejected> {
        self.with(|s| match &s.refuse_apply {
            Some(reason) => Err(ApplyRejected(reason.clone())),
            None => {
                s.applied.push((*sim, *telemetry));
                Ok(())
            }
        })
    }
}

impl TelemetrySource for SimRuntime {
    fn health(&self) -> HealthSnapshot {
        self.with(|s| {
            let state = if s.session.is_some() {
                RuntimeState::SessionActive
            } else {
                RuntimeState::Idle
            };
            HealthSnapshot {
                system: SystemMetrics {
                    cpu_load_ratio: Some(0.1),
                    mem_used_bytes: Some(512 * 1024 * 1024),
                    mem_total_bytes: Some(4096 * 1024 * 1024),
                    temperature_c: None,
                },
                runtime: RuntimeMetrics {
                    state,
                    ticks_total: 0,
                    tick_overruns_total: 0,
                    frames_emitted_total: 0,
                    ws_clients: 0,
                },
                tracking: TrackingMetrics {
                    hand_frames_total: 0,
                    tracking_losses_total: 0,
                },
                peripheral: PeripheralMetrics {
                    connected: false,
                    frames_ok_total: 0,
                    frames_rejected_total: 0,
                    link_losses_total: 0,
                },
                reported_peripheral: ReportedPeripheral {
                    connected: false,
                    stop_asserted: true,
                    fw_version: None,
                    hw_rev: None,
                    device_serial: None,
                    watchdog_reset: false,
                    host_timeout: false,
                },
                reported_runtime: ReportedRuntime {
                    state,
                    version: s.version.clone(),
                    session_id: s.session.map(|(id, _)| id),
                    active_case: s.session.and_then(|(_, case)| case),
                },
                disk_total_bytes: 64 * 1024 * 1024 * 1024,
                disk_free_bytes: 32 * 1024 * 1024 * 1024,
            }
        })
    }

    fn latency(&self) -> Option<TelemetryLatency> {
        self.with(|s| s.latency.clone())
    }
}

impl CommandHandler for SimRuntime {
    fn run_self_test(&self, tests: &[SelfTest]) -> Vec<SelfTestOutcome> {
        self.with(|s| {
            s.self_test_runs += 1;
            tests
                .iter()
                .map(|t| {
                    let passed = !s.failing_tests.contains(t);
                    SelfTestOutcome {
                        test: *t,
                        passed,
                        detail: if passed {
                            "simulated pass"
                        } else {
                            "simulated failure"
                        }
                        .to_owned(),
                    }
                })
                .collect()
        })
    }

    fn collect_diagnostics(&self, include_logs: bool, max_bytes: u32) -> Result<Vec<u8>, String> {
        self.with(|s| {
            s.diagnostics_runs += 1;
            let mut archive = format!(
                "simulated diagnostics\nversion={}\ninclude_logs={include_logs}\n",
                s.version
            )
            .into_bytes();
            archive.truncate(max_bytes as usize);
            Ok(archive)
        })
    }
}

/// Session logs as files `<session_id>.jsonl` in a directory; an upload is recorded by
/// writing `<session_id>.uploaded` next to it (the log itself is kept).
#[derive(Debug, Clone)]
pub struct DirSessionSource {
    dir: PathBuf,
}

impl DirSessionSource {
    /// Logs live in `dir`.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }
}

impl SessionSource for DirSessionSource {
    fn pending(&self) -> Vec<PendingSessionLog> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut found: BTreeMap<std::time::SystemTime, Vec<PendingSessionLog>> = BTreeMap::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(session_id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| SessionId::parse(s).ok())
            else {
                continue;
            };
            if path.with_extension("uploaded").exists() {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            found
                .entry(modified)
                .or_default()
                .push(PendingSessionLog { session_id, path });
        }
        found.into_values().flatten().collect()
    }

    fn mark_uploaded(&self, session_id: &SessionId) -> Result<(), String> {
        let marker = self.dir.join(format!("{session_id}.uploaded"));
        crate::persist::write_atomic(&marker, b"").map_err(|e| e.to_string())
    }
}
