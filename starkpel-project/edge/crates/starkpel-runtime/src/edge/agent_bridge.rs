//! Integration with the IoT agent (`starkpel-agent`), optional: the runtime works the same
//! without a broker.
//!
//! - [`ShadowApplier`]: the desired quality becomes a `sim_config` decision of the loop (cause
//!   `shadow`); the telemetry period is kept for the agent.
//! - [`TelemetrySource`]: health from the loop counters, the fan-out and the peripheral
//!   thread; latencies from the probes of the loop (part A), measured on this machine.
//! - [`CommandHandler`]: self-test and a diagnostics bundle without case data.
//! - [`SessionSource`]: finished session logs, never the one being written.
//! - Session permits: a task refreshes the permit from the agent's ticket store
//!   ([`AgentHandle::session_permit`]), and every `start_session` goes through
//!   [`AgentHandle::authorize_session`] with the named operator first.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};
use starkpel_agent::agent::{self, AgentHandle, Integrations};
use starkpel_agent::clock::ClockConfig;
use starkpel_agent::config::{AgentConfig, MqttConfig, TlsFiles, TrustStore};
use starkpel_agent::ota::SimInstaller;
use starkpel_agent::tickets;
use starkpel_agent::traits::{
    ApplyRejected, CommandHandler, DirSessionSource, HealthSnapshot, PendingSessionLog,
    SelfTestOutcome, SessionSource, ShadowApplier, TelemetrySource,
};
use starkpel_core::common::{Quality, RuntimeState, SupervisorState};
use starkpel_core::ids::{CanonicalUuid, DeviceId, Semver, SessionId, TargetTriple, TenantId};
use starkpel_core::mqtt::{
    PeripheralMetrics, ReportedPeripheral, ReportedRuntime, RuntimeMetrics, SelfTest, ShadowSim,
    ShadowTelemetry, SystemMetrics, TelemetryLatency, TrackingMetrics,
};
use starkpel_core::session_log::SimConfigCause;
use starkpel_core::time::{Clock, SystemWallClock};
use starkpel_scene::CaseData;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::engine::SessionPermit;
use crate::inputs::SimConfigChange;

use super::config::{AgentSection, PeripheralAdapter};
use super::hub::Hub;
use super::peripheral::HidStats;
use super::queues::RtStats;
use super::rt::RtControl;
use super::server::AuthRequest;
use super::sysinfo;

/// What the bridge reads and drives.
pub struct BridgeContext {
    /// Fan-out (latest status of the loop).
    pub hub: Arc<Hub>,
    /// Loop counters.
    pub stats: Arc<RtStats>,
    /// Peripheral thread counters.
    pub hid_stats: Option<Arc<HidStats>>,
    /// Selected peripheral adapter.
    pub peripheral: PeripheralAdapter,
    /// Decisions for the loop.
    pub control: SyncSender<RtControl>,
    /// Loaded case.
    pub case: Option<Arc<CaseData>>,
    /// Its directory.
    pub bundle_dir: Option<PathBuf>,
    /// Session logs.
    pub sessions_dir: PathBuf,
    /// Runtime clock.
    pub clock: Arc<dyn Clock>,
    /// Boot identifier.
    pub boot_id: CanonicalUuid,
    /// Runtime version.
    pub version: Semver,
    /// Runtime target.
    pub target: TargetTriple,
    /// Adapters and rates, for diagnostics.
    pub config_summary: String,
    /// Session permits come from rehearsal tickets (`runtime.session.ticket_required`). When
    /// false the loop keeps its local development permit and the agent authorizes nothing.
    pub tickets: bool,
}

/// The agent's view of this runtime (implements the four integration traits).
pub struct EdgeIntegration {
    ctx: BridgeContext,
    period_s: AtomicU16,
    applied_quality: Mutex<Option<Quality>>,
    sessions: DirSessionSource,
}

impl std::fmt::Debug for EdgeIntegration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EdgeIntegration")
    }
}

/// Maps the supervisor state to the runtime state of the agent's documents.
#[must_use]
pub const fn runtime_state(state: SupervisorState) -> RuntimeState {
    match state {
        SupervisorState::Idle | SupervisorState::Ready => RuntimeState::Idle,
        SupervisorState::Active | SupervisorState::Degraded => RuntimeState::SessionActive,
        SupervisorState::Paused | SupervisorState::Stopped => RuntimeState::Paused,
        SupervisorState::Fault => RuntimeState::Fault,
    }
}

impl EdgeIntegration {
    fn active_session(&self) -> Option<SessionId> {
        self.ctx.hub.latest_status().and_then(|s| s.session_id)
    }

    /// Telemetry period last applied from the shadow, seconds (0 before the first).
    #[must_use]
    pub fn period_s(&self) -> u16 {
        self.period_s.load(Ordering::Relaxed)
    }

    fn peripheral_connected(&self) -> bool {
        match (&self.ctx.hid_stats, self.ctx.peripheral) {
            (Some(h), _) => h.connected.load(Ordering::Relaxed),
            (None, PeripheralAdapter::None) => false,
            (None, _) => self
                .ctx
                .hub
                .latest_status()
                .is_some_and(|s| s.peripheral.connected),
        }
    }

    fn self_test(&self, test: SelfTest) -> SelfTestOutcome {
        let (passed, detail) = match test {
            SelfTest::Clock => self.test_clock(),
            SelfTest::Storage => self.test_storage(),
            SelfTest::CaseStore => self.test_case_store(),
            SelfTest::Peripheral => {
                if self.ctx.peripheral == PeripheralAdapter::None {
                    (false, "no peripheral adapter configured".to_owned())
                } else if self.peripheral_connected() {
                    (true, "peripheral connected".to_owned())
                } else {
                    (false, "peripheral not connected".to_owned())
                }
            }
            SelfTest::Runtime => {
                let snap = self.ctx.stats.snapshot();
                let last = self.ctx.stats.last_tick_ns.load(Ordering::Relaxed);
                let age_ns = self.ctx.clock.now().0.saturating_sub(last);
                if snap.running && age_ns < 1_000_000_000 {
                    (
                        true,
                        format!(
                            "loop running: {} ticks, {} lost, {} overruns",
                            snap.ticks, snap.ticks_lost, snap.overruns
                        ),
                    )
                } else {
                    (false, "the real-time loop is not ticking".to_owned())
                }
            }
        };
        SelfTestOutcome {
            test,
            passed,
            detail,
        }
    }

    fn test_clock(&self) -> (bool, String) {
        let a = self.ctx.clock.now().0;
        std::thread::sleep(Duration::from_millis(2));
        let b = self.ctx.clock.now().0;
        let wall = starkpel_core::time::WallClock::now_utc(&SystemWallClock);
        // 2020-01-01T00:00:00Z: a wall clock before it has never been set.
        let plausible = wall.unix_micros() > 1_577_836_800_000_000;
        match (b > a, plausible) {
            (true, true) => (
                true,
                "monotonic clock advances; wall clock plausible".to_owned(),
            ),
            (false, _) => (false, "monotonic clock does not advance".to_owned()),
            (true, false) => (false, "wall clock earlier than 2020".to_owned()),
        }
    }

    fn test_storage(&self) -> (bool, String) {
        let probe = self
            .ctx
            .sessions_dir
            .join(format!(".selftest-{}", CanonicalUuid::random()));
        let result = std::fs::write(&probe, b"probe")
            .and_then(|()| std::fs::read(&probe))
            .and_then(|bytes| {
                std::fs::remove_file(&probe)?;
                Ok(bytes == b"probe")
            });
        match result {
            Ok(true) => (true, "sessions directory writable".to_owned()),
            Ok(false) => (false, "sessions directory read back differs".to_owned()),
            Err(e) => (false, format!("sessions directory not writable: {e}")),
        }
    }

    fn test_case_store(&self) -> (bool, String) {
        let (Some(case), Some(dir)) = (&self.ctx.case, &self.ctx.bundle_dir) else {
            return (false, "no case loaded".to_owned());
        };
        match std::fs::read(dir.join("manifest.json")) {
            Ok(bytes)
                if hex::encode(Sha256::digest(&bytes)) == case.manifest_sha256().to_string() =>
            {
                (
                    true,
                    "manifest of the loaded case unchanged on disk".to_owned(),
                )
            }
            Ok(_) => (
                false,
                "manifest on disk differs from the loaded one".to_owned(),
            ),
            Err(e) => (false, format!("manifest not readable: {e}")),
        }
    }
}

impl ShadowApplier for EdgeIntegration {
    fn apply(&self, sim: &ShadowSim, telemetry: &ShadowTelemetry) -> Result<(), ApplyRejected> {
        self.period_s.store(telemetry.period_s, Ordering::Relaxed);
        let mut applied = self
            .applied_quality
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *applied == Some(sim.quality) {
            return Ok(());
        }
        let change = SimConfigChange {
            quality: sim.quality,
            cause: SimConfigCause::Shadow,
        };
        self.ctx
            .control
            .try_send(RtControl::SimConfig(change))
            .map_err(|_| ApplyRejected("the real-time loop is not taking decisions".to_owned()))?;
        info!(quality = %sim.quality, "configured quality from the device shadow");
        *applied = Some(sim.quality);
        Ok(())
    }
}

impl TelemetrySource for EdgeIntegration {
    fn health(&self) -> HealthSnapshot {
        let snap = self.ctx.stats.snapshot();
        let status = self.ctx.hub.latest_status();
        let state = runtime_state(self.ctx.stats.supervisor());
        let (cpu, mem) = (sysinfo::cpu_load_ratio(), sysinfo::memory());
        let (disk_total, disk_free) = sysinfo::disk(&self.ctx.sessions_dir).unwrap_or((0, 0));
        let hid = self.ctx.hid_stats.as_deref();
        let load =
            |a: Option<&std::sync::atomic::AtomicU64>| a.map_or(0, |a| a.load(Ordering::Relaxed));
        let levels = status.as_ref().map(|s| s.peripheral);
        let connected = self.peripheral_connected();
        HealthSnapshot {
            system: SystemMetrics {
                cpu_load_ratio: cpu,
                mem_used_bytes: mem.map(|m| m.0),
                mem_total_bytes: mem.map(|m| m.1),
                temperature_c: None,
            },
            runtime: RuntimeMetrics {
                state,
                ticks_total: snap.ticks,
                tick_overruns_total: snap.overruns,
                frames_emitted_total: snap.frames,
                ws_clients: u16::try_from(self.ctx.hub.conn_count()).unwrap_or(u16::MAX),
            },
            tracking: TrackingMetrics {
                hand_frames_total: self.ctx.stats.hand_frames.load(Ordering::Relaxed),
                tracking_losses_total: self.ctx.stats.tracking_losses.load(Ordering::Relaxed),
            },
            peripheral: PeripheralMetrics {
                connected,
                frames_ok_total: load(hid.map(|h| &h.frames_ok)),
                frames_rejected_total: load(hid.map(|h| &h.frames_rejected)),
                link_losses_total: load(hid.map(|h| &h.link_losses)),
            },
            reported_peripheral: ReportedPeripheral {
                connected,
                stop_asserted: levels.is_none_or(|l| l.stop_asserted),
                fw_version: None,
                hw_rev: None,
                device_serial: None,
                watchdog_reset: false,
                host_timeout: false,
            },
            reported_runtime: ReportedRuntime {
                state,
                version: self.ctx.version.clone(),
                session_id: status.as_ref().and_then(|s| s.session_id),
                active_case: status.as_ref().and_then(|s| s.case),
            },
            disk_total_bytes: disk_total,
            disk_free_bytes: disk_free,
        }
    }

    fn latency(&self) -> Option<TelemetryLatency> {
        self.ctx.hub.latest_status().and_then(|s| s.telemetry)
    }
}

impl CommandHandler for EdgeIntegration {
    fn run_self_test(&self, tests: &[SelfTest]) -> Vec<SelfTestOutcome> {
        tests.iter().map(|t| self.self_test(*t)).collect()
    }

    fn collect_diagnostics(&self, include_logs: bool, max_bytes: u32) -> Result<Vec<u8>, String> {
        // No case data: no case identifiers, titles, geometry or session contents.
        let snap = self.ctx.stats.snapshot();
        let conns = self.ctx.hub.conn_stats();
        let doc = serde_json::json!({
            "runtime": {
                "name": super::RUNTIME_NAME,
                "version": self.ctx.version.to_string(),
                "target": self.ctx.target.to_string(),
                "boot_id": self.ctx.boot_id.to_string(),
                "config": self.ctx.config_summary,
            },
            "loop": {
                "running": snap.running,
                "ticks": snap.ticks,
                "ticks_lost": snap.ticks_lost,
                "catchup_steps": snap.catchup_steps,
                "overruns": snap.overruns,
                "frames": snap.frames,
                "output_dropped": snap.output_dropped,
                "events_lost": snap.events_lost,
                "recorder_errors": snap.recorder_errors,
                "max_compute_ns": snap.max_compute_ns,
                "supervisor": self.ctx.stats.supervisor().as_str(),
            },
            "case_loaded": self.ctx.case.is_some(),
            "ws": {
                "connections": conns.len(),
                "frames_dropped": self.ctx.hub.frames_dropped(),
                "closed_slow": self.ctx.hub.closed_slow(),
            },
            "peripheral": {
                "adapter": format!("{:?}", self.ctx.peripheral),
                "connected": self.peripheral_connected(),
            },
            "logs": if include_logs {
                "not collected: the runtime logs to standard error (journal)"
            } else {
                "not requested"
            },
        });
        let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
        bytes.truncate(usize::try_from(max_bytes).unwrap_or(usize::MAX));
        Ok(bytes)
    }
}

impl SessionSource for EdgeIntegration {
    fn pending(&self) -> Vec<PendingSessionLog> {
        let active = self.active_session();
        self.sessions
            .pending()
            .into_iter()
            .filter(|p| Some(p.session_id) != active)
            .collect()
    }

    fn mark_uploaded(&self, session_id: &SessionId) -> Result<(), String> {
        self.sessions.mark_uploaded(session_id)
    }
}

/// Converts the agent's permit into the engine's.
#[must_use]
pub fn engine_permit(p: tickets::SessionPermit) -> SessionPermit {
    SessionPermit {
        ticket_id: Some(p.ticket_id),
        authorized_users: p.authorized_users,
        scope_note: Some(p.scope_note),
    }
}

/// The running agent and its tasks.
pub struct AgentBridge {
    handle: Arc<AgentHandle>,
    integration: Arc<EdgeIntegration>,
    auth_tx: Option<mpsc::Sender<AuthRequest>>,
    tasks: Vec<JoinHandle<()>>,
    stop: watch::Sender<bool>,
}

impl std::fmt::Debug for AgentBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AgentBridge")
    }
}

impl AgentBridge {
    /// Sender of `start_session` ticket checks (for the server); `None` without tickets.
    #[must_use]
    pub fn authorizer(&self) -> Option<mpsc::Sender<AuthRequest>> {
        self.auth_tx.clone()
    }

    /// The agent.
    #[must_use]
    pub fn handle(&self) -> &AgentHandle {
        &self.handle
    }

    /// The integration (shadow period, health).
    #[must_use]
    pub fn integration(&self) -> &EdgeIntegration {
        &self.integration
    }

    /// Stops the tasks and the agent (presence `offline`).
    pub async fn shutdown(self) {
        self.stop.send_replace(true);
        for t in self.tasks {
            let _ = tokio::time::timeout(Duration::from_secs(2), t).await;
        }
        match Arc::try_unwrap(self.handle) {
            Ok(handle) => {
                let _ = handle.session_ended().await;
                if let Err(e) =
                    tokio::time::timeout(Duration::from_secs(5), handle.shutdown()).await
                {
                    warn!(error = %e, "agent did not stop in time");
                }
            }
            Err(_) => warn!("agent handle still shared at shutdown"),
        }
    }
}

/// Starts the agent and the bridge tasks.
///
/// # Errors
/// The agent configuration is invalid or the agent could not start (its persistent state is
/// not usable). A missing broker is not an error: the agent keeps retrying.
pub async fn start(section: &AgentSection, ctx: BridgeContext) -> Result<AgentBridge, String> {
    let tenant = TenantId::new(&section.tenant_id).map_err(|e| e.to_string())?;
    let device = DeviceId::new(&section.device_id).map_err(|e| e.to_string())?;
    let mut mqtt = MqttConfig::plain(section.mqtt_host.clone(), section.mqtt_port);
    mqtt.tls = section.tls.as_ref().map(|t| TlsFiles {
        ca_pem: t.ca_pem.clone(),
        client_cert_pem: t.client_cert_pem.clone(),
        client_key_pem: t.client_key_pem.clone(),
    });
    let mut config = AgentConfig::new(
        tenant,
        device,
        section.data_dir.clone(),
        ctx.version.clone(),
        ctx.target.clone(),
        mqtt,
    );
    config.trust = TrustStore {
        keys: section.trusted_keys.clone(),
    };
    config.clock = ClockConfig {
        rtc_backed: section.clock_rtc_backed,
        ..ClockConfig::default()
    };
    let case = ctx.case.as_ref().map(|c| c.case_ref());
    let tickets = ctx.tickets;
    let control = ctx.control.clone();
    let hub = Arc::clone(&ctx.hub);
    let integration = Arc::new(EdgeIntegration {
        sessions: DirSessionSource::new(ctx.sessions_dir.clone()),
        ctx,
        period_s: AtomicU16::new(0),
        applied_quality: Mutex::new(None),
    });
    let integrations = Integrations {
        applier: integration.clone(),
        telemetry: integration.clone(),
        commands: integration.clone(),
        sessions: integration.clone(),
        installer: Arc::new(SimInstaller::new(integration.ctx.version.clone())),
        wall_clock: Arc::new(SystemWallClock),
    };
    let handle = Arc::new(
        agent::start(config, integrations)
            .await
            .map_err(|e| e.to_string())?,
    );
    info!("IoT agent started");
    let (stop, stop_rx) = watch::channel(false);
    let (auth_tx, auth_rx) = mpsc::channel(16);
    let refresh = Duration::from_millis(u64::from(section.permit_refresh_ms));
    let sent: SentPermit = Arc::default();
    let mut tasks = vec![tokio::spawn(session_end_task(
        Arc::clone(&handle),
        hub,
        stop_rx.clone(),
    ))];
    if tickets {
        tasks.push(tokio::spawn(permit_task(
            Arc::clone(&handle),
            case,
            control.clone(),
            Arc::clone(&sent),
            refresh,
            stop_rx.clone(),
        )));
        tasks.push(tokio::spawn(authorize_task(
            Arc::clone(&handle),
            case,
            control,
            sent,
            auth_rx,
            stop_rx,
        )));
    } else {
        info!("rehearsal tickets not required: the agent does not authorize sessions");
    }
    Ok(AgentBridge {
        handle,
        integration,
        auth_tx: tickets.then_some(auth_tx),
        tasks,
        stop,
    })
}

/// The permit last sent to the loop (shared by the refresh and the ticket check).
type SentPermit = Arc<Mutex<Option<SessionPermit>>>;

fn same_permit(a: Option<&SessionPermit>, b: Option<&SessionPermit>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.ticket_id == b.ticket_id && a.authorized_users == b.authorized_users
        }
        _ => false,
    }
}

/// Keeps the engine's permit in line with the agent's ticket store.
async fn permit_task(
    handle: Arc<AgentHandle>,
    case: Option<starkpel_core::common::CaseRef>,
    control: SyncSender<RtControl>,
    sent: SentPermit,
    every: Duration,
    mut stop: watch::Receiver<bool>,
) {
    let Some(case) = case else { return };
    let mut first = true;
    let mut interval = tokio::time::interval(every);
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            _ = stop.wait_for(|v| *v) => return,
        }
        let permit = match handle.session_permit(case).await {
            Ok(Ok(p)) => Some(engine_permit(p)),
            Ok(Err(denial)) => {
                if first {
                    info!(reason = %denial, "no session permit");
                }
                None
            }
            Err(_) => return,
        };
        let mut current = sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if first || !same_permit(current.as_ref(), permit.as_ref()) {
            if permit.is_some() {
                info!("session permit granted by a rehearsal ticket");
            } else if current.is_some() {
                info!("session permit withdrawn");
            }
            if control
                .try_send(RtControl::SetPermit(permit.clone()))
                .is_ok()
            {
                *current = permit;
                first = false;
            }
        }
    }
}

/// Checks each `start_session` with the agent, sets the resulting permit and queues the
/// command right after it.
async fn authorize_task(
    handle: Arc<AgentHandle>,
    case: Option<starkpel_core::common::CaseRef>,
    control: SyncSender<RtControl>,
    sent: SentPermit,
    mut requests: mpsc::Receiver<AuthRequest>,
    mut stop: watch::Receiver<bool>,
) {
    loop {
        let request = tokio::select! {
            r = requests.recv() => match r { Some(r) => r, None => return },
            _ = stop.wait_for(|v| *v) => return,
        };
        let AuthRequest {
            operator,
            command,
            done,
        } = request;
        let item = match (case, operator) {
            (Some(case), Some(user)) => {
                let permit = match handle.authorize_session(case, user).await {
                    Ok(Ok(p)) => Some(engine_permit(p)),
                    Ok(Err(denial)) => {
                        info!(reason = %denial, "start_session refused by the ticket check");
                        None
                    }
                    Err(e) => {
                        warn!(error = %e, "agent not available for the ticket check");
                        None
                    }
                };
                *sent
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = permit.clone();
                RtControl::Authorized { permit, command }
            }
            // No case or no operator named: the engine answers the command itself.
            _ => RtControl::Command(command),
        };
        if control.try_send(item).is_err() {
            warn!("start_session dropped: the loop is not taking decisions");
        }
        let _ = done.send(());
    }
}

/// Tells the agent when a session ends, so it uploads the finished log.
async fn session_end_task(
    handle: Arc<AgentHandle>,
    hub: Arc<Hub>,
    mut stop: watch::Receiver<bool>,
) {
    let mut active: Option<SessionId> = None;
    let mut interval = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            _ = stop.wait_for(|v| *v) => return,
        }
        let now = hub.latest_status().and_then(|s| s.session_id);
        if active.is_some() && now != active {
            let _ = handle.session_ended().await;
        }
        active = now;
    }
}
