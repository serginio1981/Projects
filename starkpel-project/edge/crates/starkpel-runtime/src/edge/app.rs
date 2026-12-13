//! Wiring of the `starkpel-edge` process: the real-time thread, the `hid-io` thread, the
//! fan-out, the HTTP/WebSocket server, the optional IoT agent and a 1 Hz monitor, plus an
//! orderly shutdown that ends the session and closes its log.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use starkpel_core::common::{SessionUser, SupervisorState};
use starkpel_core::ids::{CanonicalUuid, DeviceId, Semver, Slug, TargetTriple, TenantId};
use starkpel_core::peripheral::PeripheralSource;
use starkpel_core::serde_util::ConstU32;
use starkpel_core::session_log::{LogDevice, RuntimeInfo};
use starkpel_core::time::{Clock, SystemClock};
use starkpel_core::ws::{
    BinaryChannels, ConnectionRole, DisplayInfo, InputPolicy, PeerInfo, ProtocolName, ServerHello,
    SessionPolicy,
};
use starkpel_scene::CaseData;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::engine::{EngineIdentity, SessionPermit};

use super::agent_bridge::{self, AgentBridge, BridgeContext};
use super::bundle::{self, BundleLoadError};
use super::config::{EdgeConfig, EdgeConfigError, HandsAdapter, PeripheralAdapter};
use super::hub::Hub;
use super::peripheral::{spawn_hid_io, HidIo, HidStats, HidTransportKind, SimSwitches};
use super::queues::{HandQueue, PeripheralMailbox, RtStats, RtStatsSnapshot};
use super::recorder_thread::{self, RecorderStats};
use super::rt::{self, RtControl, RtSetup, RtStartError, RtWiring};
use super::server::{self, PeripheralSink, ServerState};
use super::{target_triple, RUNTIME_NAME, RUNTIME_VERSION};

/// Why [`Edge::control`] dropped a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ControlRejected {
    /// The control queue of the loop is full.
    #[error("the control queue of the real-time loop is full")]
    Full,
    /// The loop has ended.
    #[error("the real-time loop has ended")]
    Ended,
}

/// Why the process could not start.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// Invalid configuration.
    #[error("configuration: {0}")]
    Config(#[from] EdgeConfigError),
    /// The case could not be loaded.
    #[error("case: {0}")]
    Bundle(#[from] BundleLoadError),
    /// The server address is not available.
    #[error("cannot listen on {addr}: {source}")]
    Bind {
        /// Address.
        addr: SocketAddr,
        /// Cause.
        source: std::io::Error,
    },
    /// The real-time loop did not start.
    #[error("real-time loop: {0}")]
    Rt(#[from] RtStartError),
    /// The `hid-io` thread did not start.
    #[error("peripheral thread: {0}")]
    Hid(std::io::Error),
    /// The IoT agent did not start.
    #[error("agent: {0}")]
    Agent(String),
    /// The display description is invalid.
    #[error("display: {0}")]
    Display(String),
    /// The sessions directory is not usable.
    #[error("sessions directory {path}: {source}")]
    Sessions {
        /// Directory.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
}

/// Counters at the end of [`Edge::shutdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Loop counters.
    pub stats: RtStatsSnapshot,
    /// `true` when the loop thread ended (session closed).
    pub loop_joined: bool,
    /// `true` when the recorder thread ended after writing and syncing what was queued.
    pub log_written: bool,
}

/// The running process.
pub struct Edge {
    /// Address the server listens on.
    pub local_addr: SocketAddr,
    /// Output fan-out.
    pub hub: Arc<Hub>,
    /// Loop counters.
    pub stats: Arc<RtStats>,
    /// Counters of the `hid-io` thread, when one runs.
    pub hid_stats: Option<Arc<HidStats>>,
    /// Switches of the node simulated in Rust, when that adapter is selected.
    pub sim_switches: Option<Arc<SimSwitches>>,
    /// Mailbox S2.
    pub mailbox: Arc<PeripheralMailbox>,
    /// Boot identifier (`hello.runtime_boot_id`).
    pub boot_id: CanonicalUuid,
    /// Where session logs are written.
    pub sessions_dir: PathBuf,
    /// Server state (counters of the connections).
    pub server: Arc<ServerState>,
    /// Counters of the `recorder` thread.
    pub recorder_stats: Arc<RecorderStats>,
    control: SyncSender<RtControl>,
    shutdown: watch::Sender<bool>,
    rt_thread: Option<std::thread::JoinHandle<()>>,
    recorder_thread: Option<std::thread::JoinHandle<()>>,
    hid_io: Option<HidIo>,
    server_task: JoinHandle<()>,
    fanout: JoinHandle<()>,
    monitor: JoinHandle<()>,
    agent: Option<AgentBridge>,
}

impl std::fmt::Debug for Edge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Edge")
            .field("local_addr", &self.local_addr)
            .field("boot_id", &self.boot_id)
            .finish_non_exhaustive()
    }
}

fn runtime_info() -> RuntimeInfo {
    // Both are fixed strings that satisfy their formats (checked by a unit test).
    RuntimeInfo {
        name: RUNTIME_NAME.to_owned(),
        version: RUNTIME_VERSION
            .parse::<Semver>()
            .unwrap_or_else(|_| unreachable!("crate version is semver")),
        target: target_triple()
            .parse::<TargetTriple>()
            .unwrap_or_else(|_| unreachable!("target triple literal is valid")),
    }
}

/// The development permit of `session.dev_authorized_users` (only when no ticket is
/// required).
#[must_use]
pub fn dev_permit(users: &[SessionUser], ticket_required: bool) -> Option<SessionPermit> {
    (!ticket_required && !users.is_empty()).then(|| SessionPermit {
        ticket_id: None,
        authorized_users: users.to_vec(),
        scope_note: Some("Local development permit (no rehearsal ticket)".to_owned()),
    })
}

/// The listening socket. Its send buffer size is inherited by the accepted connections
/// (Linux): a client that does not read fills a bounded kernel buffer and then loses frames
/// in the fan-out, instead of receiving them seconds late.
/// Longest wait for the first step of the loop before the server starts listening.
const FIRST_TICK_WAIT: Duration = Duration::from_secs(2);

/// Waits until the loop has completed a step, at most `limit`. On timeout the server starts
/// anyway and `/healthz` answers 503 until the loop steps.
async fn wait_first_tick(stats: &RtStats, limit: Duration) {
    let start = tokio::time::Instant::now();
    while stats.last_tick_ns.load(Ordering::Relaxed) == 0 {
        if start.elapsed() >= limit {
            warn!("the real-time loop has not stepped yet; /healthz reports unavailable");
            return;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

fn bind_listener(addr: SocketAddr, send_buffer: u32) -> std::io::Result<tokio::net::TcpListener> {
    let socket = if addr.is_ipv4() {
        tokio::net::TcpSocket::new_v4()?
    } else {
        tokio::net::TcpSocket::new_v6()?
    };
    #[cfg(unix)]
    socket.set_reuseaddr(true)?;
    socket.set_send_buffer_size(send_buffer)?;
    socket.bind(addr)?;
    socket.listen(1024)
}

/// Identity of the engine for this configuration.
#[must_use]
pub fn engine_identity(config: &EdgeConfig, boot_id: &CanonicalUuid) -> EngineIdentity {
    let device = config.agent_enabled().and_then(|a| {
        Some(LogDevice {
            tenant_id: TenantId::new(&a.tenant_id).ok()?,
            device_id: DeviceId::new(&a.device_id).ok()?,
        })
    });
    let hands = match config.io.hands {
        HandsAdapter::Websocket => "sim.ws",
        HandsAdapter::None => "none",
    };
    // The contract has no "none" peripheral source; a runtime without a peripheral records
    // `sim_ws` (nothing ever arrives, the peripheral stays lost).
    let peripheral_source = match config.io.peripheral {
        PeripheralAdapter::Websocket | PeripheralAdapter::None => PeripheralSource::SimWs,
        PeripheralAdapter::SimNode | PeripheralAdapter::Tcp => PeripheralSource::LinkSim,
    };
    EngineIdentity {
        boot_id: boot_id.to_string(),
        runtime: runtime_info(),
        device,
        hands_source: Slug::new(hands).unwrap_or_else(|_| unreachable!("valid slug literal")),
        peripheral_source,
    }
}

/// The `hello` of this configuration, without the per-connection members.
///
/// # Errors
/// The display description is invalid.
pub fn hello_template(
    config: &EdgeConfig,
    case: Option<&CaseData>,
    boot_id: CanonicalUuid,
) -> Result<ServerHello, AppError> {
    let rt = &config.runtime;
    let view_set = config.display.describe().map_err(AppError::Display)?;
    let view_set = serde_json::to_value(&view_set).map_err(|e| AppError::Display(e.to_string()))?;
    Ok(ServerHello {
        protocol: ProtocolName,
        protocol_version: ConstU32,
        server: PeerInfo {
            name: RUNTIME_NAME.to_owned(),
            version: runtime_info().version,
        },
        runtime_boot_id: boot_id,
        granted_role: ConnectionRole::Observer,
        tick_rate_hz: rt.rates.tick_rate_hz,
        frame_rate_hz: rt.rates.frame_rate_hz,
        inputs: InputPolicy {
            hand_frames_accepted: config.io.hands == HandsAdapter::Websocket,
            peripheral_state_accepted: matches!(
                config.io.peripheral,
                PeripheralAdapter::Websocket | PeripheralAdapter::SimNode
            ),
            peripheral_timeout_ms: rt.inputs.peripheral_timeout_ms,
            aux_long_press_ms: rt.gesture.interaction.aux_long_press_ms,
            disarm_after_clutch_released_ms: rt.gesture.interaction.disarm_after_clutch_released_ms,
        },
        binary: BinaryChannels {
            particle_positions: false,
            surface_topology: false,
        },
        session: SessionPolicy {
            ticket_required: rt.session.ticket_required,
        },
        case: case.map(CaseData::case_summary),
        display: DisplayInfo { view_set },
    })
}

impl Edge {
    /// Starts everything. Must be called inside a tokio runtime.
    ///
    /// # Errors
    /// See [`AppError`].
    #[allow(clippy::too_many_lines)]
    pub async fn start(config: EdgeConfig) -> Result<Edge, AppError> {
        config.validate()?;
        let runtime = config.runtime.clone();
        let sessions_dir = runtime.paths.sessions_dir.clone();
        std::fs::create_dir_all(&sessions_dir).map_err(|source| AppError::Sessions {
            path: sessions_dir.clone(),
            source,
        })?;
        let case = match &config.case.bundle_dir {
            Some(dir) => {
                let case = bundle::load_case(dir, config.case.pubkey.as_deref())?;
                info!(
                    signature_verified = case.signature_verified(),
                    "case bundle loaded"
                );
                Some(Arc::new(case))
            }
            None => {
                info!("no case bundle configured; the runtime starts idle");
                None
            }
        };
        let boot_id = CanonicalUuid::random();
        let hello = hello_template(&config, case.as_deref(), boot_id)?;

        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let stats = Arc::new(RtStats::default());
        let hands = Arc::new(HandQueue::new(as_usize(config.rt.hand_queue)));
        let mailbox = Arc::new(PeripheralMailbox::new(runtime.inputs.peripheral_timeout_ms));
        let (cmd_tx, cmd_rx) = std::sync::mpsc::sync_channel(as_usize(config.rt.command_queue));
        let (ctl_tx, ctl_rx) = std::sync::mpsc::sync_channel(64);
        let (out_tx, mut out_rx) = tokio::sync::mpsc::channel(as_usize(config.rt.output_queue));
        let host_state = Arc::new(AtomicU8::new(rt::host_state_code(SupervisorState::Idle)));

        let permit = dev_permit(
            &runtime.session.dev_authorized_users,
            runtime.session.ticket_required,
        );
        if runtime.session.ticket_required && config.agent_enabled().is_none() {
            warn!(
                "a rehearsal ticket is required and no agent is configured: sessions cannot start"
            );
        }
        let recorder_stats = Arc::new(RecorderStats::default());
        let (sink, recorder_thread) =
            recorder_thread::spawn(sessions_dir.clone(), Arc::clone(&recorder_stats)).map_err(
                |source| AppError::Sessions {
                    path: sessions_dir.clone(),
                    source,
                },
            )?;
        let setup = RtSetup {
            config: runtime.clone(),
            identity: engine_identity(&config, &boot_id),
            case: case.clone(),
            permit,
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
            host_state: Arc::clone(&host_state),
            max_catchup_steps: config.rt.max_catchup_steps,
        };
        let rt_thread = rt::spawn(setup, wiring)?;
        info!(
            tick_rate_hz = runtime.rates.tick_rate_hz,
            "real-time loop started"
        );

        // Peripheral adapter.
        let poll = Duration::from_millis(u64::from(config.io.hid_poll_ms));
        let (peripheral_sink, hid_io, sim_switches) = match config.io.peripheral {
            PeripheralAdapter::Websocket => {
                (PeripheralSink::Mailbox(Arc::clone(&mailbox)), None, None)
            }
            PeripheralAdapter::None => (PeripheralSink::None, None, None),
            PeripheralAdapter::SimNode => {
                let switches = Arc::new(SimSwitches::new(Duration::from_millis(u64::from(
                    runtime.inputs.peripheral_timeout_ms,
                ))));
                let io = spawn_hid_io(
                    HidTransportKind::SimNode(Arc::clone(&switches)),
                    Arc::clone(&mailbox),
                    Arc::clone(&host_state),
                    Arc::clone(&clock),
                    poll,
                )
                .map_err(AppError::Hid)?;
                (
                    PeripheralSink::SimNode(Arc::clone(&switches)),
                    Some(io),
                    Some(switches),
                )
            }
            PeripheralAdapter::Tcp => {
                let addr = config.io.peripheral_tcp_addr.ok_or_else(|| {
                    AppError::Config(EdgeConfigError::Invalid {
                        field: "io.peripheral_tcp_addr",
                        reason: "required with peripheral = \"tcp\"".to_owned(),
                    })
                })?;
                let io = spawn_hid_io(
                    HidTransportKind::Tcp(addr),
                    Arc::clone(&mailbox),
                    Arc::clone(&host_state),
                    Arc::clone(&clock),
                    poll,
                )
                .map_err(AppError::Hid)?;
                (PeripheralSink::None, Some(io), None)
            }
        };
        let hid_stats = hid_io.as_ref().map(|io| Arc::clone(&io.stats));

        // Fan-out.
        let hub = Arc::new(Hub::new());
        let fanout = {
            let hub = Arc::clone(&hub);
            tokio::spawn(async move {
                while let Some(item) = out_rx.recv().await {
                    hub.publish(item);
                }
            })
        };

        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        // Agent.
        let agent = match config.agent_enabled() {
            Some(section) => Some(
                agent_bridge::start(
                    section,
                    BridgeContext {
                        hub: Arc::clone(&hub),
                        stats: Arc::clone(&stats),
                        hid_stats: hid_stats.clone(),
                        peripheral: config.io.peripheral,
                        control: ctl_tx.clone(),
                        case: case.clone(),
                        bundle_dir: config.case.bundle_dir.clone(),
                        sessions_dir: sessions_dir.clone(),
                        clock: Arc::clone(&clock),
                        boot_id,
                        version: runtime_info().version,
                        target: runtime_info().target,
                        config_summary: config_summary(&config),
                        tickets: config.runtime.session.ticket_required,
                    },
                )
                .await
                .map_err(AppError::Agent)?,
            ),
            None => None,
        };

        let state = Arc::new(ServerState {
            hub: Arc::clone(&hub),
            clock: Arc::clone(&clock),
            stats: Arc::clone(&stats),
            case: case.clone(),
            bundle_dir: config.case.bundle_dir.clone(),
            hello,
            hands,
            peripheral: peripheral_sink,
            commands: cmd_tx,
            controller: Mutex::new(None),
            max_connections: as_usize(config.server.max_connections),
            open: AtomicUsize::new(0),
            stale_hand_frames: AtomicU64::new(0),
            shutdown: shutdown_rx.clone(),
            authorizer: agent.as_ref().and_then(AgentBridge::authorizer),
            operator: Mutex::new(None),
        });

        // `ready` and `/healthz` mean a stepping loop: wait (bounded) for its first step
        // before accepting connections.
        wait_first_tick(&stats, FIRST_TICK_WAIT).await;
        let listener = bind_listener(config.server.bind, config.server.send_buffer_bytes).map_err(
            |source| AppError::Bind {
                addr: config.server.bind,
                source,
            },
        )?;
        let local_addr = listener.local_addr().map_err(|source| AppError::Bind {
            addr: config.server.bind,
            source,
        })?;
        let server_task = {
            let router = server::router(Arc::clone(&state));
            let mut stop = shutdown_rx.clone();
            tokio::spawn(async move {
                let serve = axum::serve(listener, router).with_graceful_shutdown(async move {
                    let _ = stop.wait_for(|v| *v).await;
                });
                if let Err(e) = serve.await {
                    warn!(error = %e, "server ended with an error");
                }
            })
        };
        info!(%local_addr, "listening (HTTP and WebSocket)");

        let monitor = tokio::spawn(monitor(Arc::clone(&stats), Arc::clone(&hub), shutdown_rx));

        Ok(Edge {
            local_addr,
            hub,
            stats,
            hid_stats,
            sim_switches,
            mailbox,
            boot_id,
            sessions_dir,
            server: state,
            control: ctl_tx,
            shutdown: shutdown_tx,
            rt_thread: Some(rt_thread),
            recorder_thread: Some(recorder_thread),
            recorder_stats,
            hid_io,
            server_task,
            fanout,
            monitor,
            agent,
        })
    }

    /// Sends a decision to the loop (between two ticks).
    ///
    /// # Errors
    /// The loop has ended or its control queue is full; the decision is dropped.
    pub fn control(&self, item: RtControl) -> Result<(), ControlRejected> {
        self.control.try_send(item).map_err(|e| match e {
            std::sync::mpsc::TrySendError::Full(_) => ControlRejected::Full,
            std::sync::mpsc::TrySendError::Disconnected(_) => ControlRejected::Ended,
        })
    }

    /// The agent bridge, when the agent runs.
    #[must_use]
    pub fn agent(&self) -> Option<&AgentBridge> {
        self.agent.as_ref()
    }

    /// Orderly shutdown: connections are closed (`1001`), the session ends with reason
    /// `shutdown` and its log is flushed and closed, the peripheral and the agent stop.
    pub async fn shutdown(mut self) -> ShutdownReport {
        info!("shutting down");
        self.shutdown.send_replace(true);
        self.hub.close_all();
        let _ = self.control.send(RtControl::Shutdown);
        let loop_joined = match self.rt_thread.take() {
            Some(thread) => tokio::task::spawn_blocking(move || thread.join().is_ok())
                .await
                .unwrap_or(false),
            None => false,
        };
        // The loop dropped its recorder: the recorder thread writes and syncs what is queued,
        // then ends.
        let log_written = match self.recorder_thread.take() {
            Some(thread) => tokio::task::spawn_blocking(move || thread.join().is_ok())
                .await
                .unwrap_or(false),
            None => false,
        };
        if let Some(io) = self.hid_io.take() {
            let _ = tokio::task::spawn_blocking(move || io.stop()).await;
        }
        if let Some(agent) = self.agent.take() {
            agent.shutdown().await;
        }
        // The loop thread dropped its sender: the fan-out drains what is left and ends.
        let _ = tokio::time::timeout(Duration::from_secs(2), &mut self.fanout).await;
        if tokio::time::timeout(Duration::from_secs(3), &mut self.server_task)
            .await
            .is_err()
        {
            self.server_task.abort();
        }
        self.monitor.abort();
        let stats = self.stats.snapshot();
        info!(
            ticks = stats.ticks,
            ticks_lost = stats.ticks_lost,
            recorder_errors = stats.recorder_errors,
            "stopped"
        );
        ShutdownReport {
            stats,
            loop_joined,
            log_written,
        }
    }
}

/// A configured size (validated to small ranges) as `usize`.
fn as_usize(v: u32) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

/// Adapter names and rates, for the diagnostics bundle (no case data).
fn config_summary(config: &EdgeConfig) -> String {
    format!(
        "tick_rate_hz={} frame_rate_hz={} hands={:?} peripheral={:?} bind={} max_catchup_steps={}",
        config.runtime.rates.tick_rate_hz,
        config.runtime.rates.frame_rate_hz,
        config.io.hands,
        config.io.peripheral,
        config.server.bind,
        config.rt.max_catchup_steps,
    )
}

/// Once per second: logs lost ticks, and closes every connection when events could not be
/// handed to the fan-out (clients reconnect and get `hello`, the topology and a fresh frame).
async fn monitor(stats: Arc<RtStats>, hub: Arc<Hub>, mut stop: watch::Receiver<bool>) {
    let mut last = stats.snapshot();
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            _ = stop.wait_for(|v| *v) => return,
        }
        let now = stats.snapshot();
        if now.ticks_lost > last.ticks_lost {
            warn!(
                lost = now.ticks_lost - last.ticks_lost,
                total = now.ticks_lost,
                "the loop was late and gave up ticks"
            );
        }
        if now.events_lost > last.events_lost {
            warn!(
                lost = now.events_lost - last.events_lost,
                "events could not reach the fan-out; closing every connection to resynchronise"
            );
            hub.close_all();
        }
        if now.recorder_errors > last.recorder_errors {
            warn!(
                total = now.recorder_errors,
                "the session recorder reported errors"
            );
        }
        last = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_info_literals_are_valid() {
        let info = runtime_info();
        assert_eq!(info.name, RUNTIME_NAME);
    }

    #[test]
    fn dev_permit_only_without_tickets() {
        let users = vec![SessionUser {
            user_id: starkpel_core::ids::UserId::new("surgeon-a").unwrap(),
            role: starkpel_core::common::SessionRole::Surgeon,
        }];
        assert!(dev_permit(&users, true).is_none());
        assert!(dev_permit(&[], false).is_none());
        let p = dev_permit(&users, false).unwrap();
        assert!(p.ticket_id.is_none());
        assert_eq!(p.authorized_users, users);
    }
}
