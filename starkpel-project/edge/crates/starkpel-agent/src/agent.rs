//! The agent actor: owns all state, drives the MQTT connection and the background jobs.
//!
//! One task runs the loop; the MQTT event loop of `rumqttc` runs in a second task (one per
//! connection) that only forwards events. Pure logic lives in the other modules; this one does
//! the I/O and the wiring.
//!
//! Connection sequence (`specs/mqtt-topics.md`): CONNECT with the retained `offline` will →
//! SUBSCRIBE `state/desired` and `cmd/req/+` → on SUBACK publish retained `online` presence →
//! publish the full `reported` state → resend the queue in order. Every telemetry message,
//! event and command response goes through the persistent queue and is removed only when its
//! PUBACK arrives (QoS 1). Presence and `reported` are not queued: they are republished on
//! every connection.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rumqttc::{
    AsyncClient, ConnectReturnCode, Event, EventLoop, LastWill, MqttOptions, Outgoing, Packet,
    QoS, SubscribeFilter, Transport,
};
use serde_json::{json, Map, Value};
use starkpel_core::common::{CaseRef, RaisedCleared, Severity};
use starkpel_core::crypto::{OtaComponent, OtaContext, OtaManifest};
use starkpel_core::ids::{CanonicalUuid, UserId};
use starkpel_core::mqtt::{
    clip_message, detail_code, AlarmCode, CaseSync, CommandRequest, CommandResponse,
    DeviceCommand, DeviceEvent, MqttBody, MqttMessage, MqttMetrics, OtaState, Presence,
    QueueMetrics, Received, Rejection, ReportedStorage, ShadowReported, TelemetryMetrics, Topics,
};
use starkpel_core::time::{Timestamp, WallClock};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::backoff::Backoff;
use crate::casesync::{CaseBoard, CaseEvent, CaseSyncer, PassSummary};
use crate::clock::{ClockGuard, ClockStatus};
use crate::commands::{self, CommandMemory, Gate};
use crate::config::{build_http_client, AgentConfig, HttpConfig, HttpSetupError};
use crate::ota::{verify_artifacts, artifact_path, Installer, OtaFinal, OtaMachine, Recovery};
use crate::persist::{self, PersistError};
use crate::queue::{DiskQueue, QueueError, RecordKind};
use crate::shadow::{DesiredInput, DesiredOutcome, Shadow};
use crate::tickets::{SessionDenial, SessionPermit};
use crate::traits::{CommandHandler, SessionSource, ShadowApplier, TelemetrySource};
use crate::transfer;

/// The runtime integrations the agent calls.
#[derive(Clone)]
pub struct Integrations {
    /// Applies shadow settings.
    pub applier: Arc<dyn ShadowApplier>,
    /// Health and latency.
    pub telemetry: Arc<dyn TelemetrySource>,
    /// Self-test and diagnostics.
    pub commands: Arc<dyn CommandHandler>,
    /// Finished session logs.
    pub sessions: Arc<dyn SessionSource>,
    /// Software installer (simulated in this prototype).
    pub installer: Arc<dyn Installer>,
    /// Wall clock (inject a manual clock in tests).
    pub wall_clock: Arc<dyn WallClock>,
}

impl std::fmt::Debug for Integrations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Integrations")
    }
}

/// Why the agent could not start or answer.
#[derive(Debug, Error)]
pub enum AgentError {
    /// Persistent state could not be read or written.
    #[error(transparent)]
    Persist(#[from] PersistError),
    /// The queue could not be opened.
    #[error(transparent)]
    Queue(#[from] QueueError),
    /// The trust store is unusable.
    #[error("trust store: {0}")]
    Trust(String),
    /// The HTTP client could not be built.
    #[error(transparent)]
    Http(#[from] HttpSetupError),
    /// The OTA state could not be resolved.
    #[error(transparent)]
    Ota(#[from] crate::ota::OtaError),
    /// The agent task is not running any more.
    #[error("the agent has stopped")]
    Stopped,
}

/// Snapshot of the agent, published after every step of the loop.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentStatus {
    /// This run's `boot_id`.
    pub boot_id: CanonicalUuid,
    /// Subscribed and `online` published.
    pub connected: bool,
    /// Successful connections after the first one.
    pub reconnects_total: u64,
    /// Incoming messages discarded by the receiver rules.
    pub discarded_total: u64,
    /// Queued messages not yet acknowledged.
    pub queue_messages: u64,
    /// Their bytes.
    pub queue_bytes: u64,
    /// Telemetry dropped by the queue policy.
    pub dropped_total: u64,
    /// `desired_version_applied`.
    pub desired_version_applied: u64,
    /// `reported` documents published.
    pub reported_published: u64,
    /// Last `reported.version` published.
    pub reported_version: u64,
    /// OTA state.
    pub ota_state: OtaState,
    /// Clock reliability.
    pub clock: ClockStatus,
    /// `reported.cases` as last computed.
    pub cases: Vec<CaseSync>,
    /// Session logs uploaded since start.
    pub sessions_uploaded: u64,
}

enum Request {
    Event(DeviceEvent, oneshot::Sender<Result<(), AgentError>>),
    Authorize {
        case: CaseRef,
        user: UserId,
        reply: oneshot::Sender<Result<SessionPermit, SessionDenial>>,
    },
    ClockSynchronised(oneshot::Sender<ClockStatus>),
    SessionEnded,
    TelemetryNow,
    UploadNow,
    Shutdown(oneshot::Sender<()>),
}

/// Handle to a running agent.
#[derive(Debug)]
pub struct AgentHandle {
    requests: mpsc::Sender<Request>,
    status: watch::Receiver<AgentStatus>,
    task: JoinHandle<()>,
}

impl AgentHandle {
    async fn ask<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<T>) -> Request,
    ) -> Result<T, AgentError> {
        let (tx, rx) = oneshot::channel();
        self.requests
            .send(make(tx))
            .await
            .map_err(|_| AgentError::Stopped)?;
        rx.await.map_err(|_| AgentError::Stopped)
    }

    /// Queues a device event (session started or ended, alarm). Events are never dropped by
    /// the queue policy.
    pub async fn emit_event(&self, event: DeviceEvent) -> Result<(), AgentError> {
        self.ask(|tx| Request::Event(event, tx)).await?
    }

    /// Offline session authorization (`signed-documents.md`, section 6.2) with the agent's
    /// clock. A denial also raises the `session_denied` alarm.
    pub async fn authorize_session(
        &self,
        case: CaseRef,
        user: UserId,
    ) -> Result<Result<SessionPermit, SessionDenial>, AgentError> {
        self.ask(|reply| Request::Authorize { case, user, reply })
            .await
    }

    /// The table clock was synchronised (reported by the time service integration).
    pub async fn mark_clock_synchronised(&self) -> Result<ClockStatus, AgentError> {
        self.ask(Request::ClockSynchronised).await
    }

    /// A rehearsal session ended: deferred case removals, a staged update and session uploads
    /// are reconsidered.
    pub async fn session_ended(&self) -> Result<(), AgentError> {
        self.requests
            .send(Request::SessionEnded)
            .await
            .map_err(|_| AgentError::Stopped)
    }

    /// Builds and queues telemetry now (tests and tools).
    pub async fn telemetry_now(&self) -> Result<(), AgentError> {
        self.requests
            .send(Request::TelemetryNow)
            .await
            .map_err(|_| AgentError::Stopped)
    }

    /// Looks for pending session logs now.
    pub async fn upload_now(&self) -> Result<(), AgentError> {
        self.requests
            .send(Request::UploadNow)
            .await
            .map_err(|_| AgentError::Stopped)
    }

    /// Latest status.
    #[must_use]
    pub fn status(&self) -> AgentStatus {
        self.status.borrow().clone()
    }

    /// A receiver of status updates.
    #[must_use]
    pub fn watch_status(&self) -> watch::Receiver<AgentStatus> {
        self.status.clone()
    }

    /// Graceful stop: publishes retained `offline` (`graceful_shutdown`), disconnects (the
    /// broker then discards the will) and waits for the task.
    pub async fn shutdown(self) -> Result<(), AgentError> {
        let (tx, rx) = oneshot::channel();
        if self.requests.send(Request::Shutdown(tx)).await.is_ok() {
            let _ = rx.await;
        }
        self.task.await.map_err(|_| AgentError::Stopped)
    }

    /// Stops the agent abruptly, as a crash would: no `offline` presence, no DISCONNECT, so
    /// the broker publishes the will. Persistent state is whatever was written.
    pub async fn abort(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

/// Starts the agent: opens the persistent state, resolves what a previous run left
/// unfinished, and spawns the loop. Must be called inside a Tokio runtime.
pub async fn start(config: AgentConfig, integrations: Integrations) -> Result<AgentHandle, AgentError> {
    let data = config.data_dir.clone();
    persist::ensure_dir(&data)?;
    // Fail early on an unusable trust store.
    let ring = config
        .trust
        .ring()
        .map_err(|e| AgentError::Trust(e.to_string()))?;
    let topics = Topics::new(config.tenant_id.clone(), config.device_id.clone());
    let (queue, recovery) = DiskQueue::open(&data.join("queue"), config.queue.clone())?;
    if recovery.truncated_segments > 0 || recovery.ignored_ack_entries > 0 {
        warn!(?recovery, "queue recovered after an interrupted write");
    }
    let (shadow, warnings) = Shadow::open(
        Some(&data.join("shadow")),
        &topics,
        config.shadow_defaults,
        &ring,
    )?;
    for w in warnings {
        eprintln!("DEBUG shadow warning {w}");
        warn!("{w}");
    }
    eprintln!("DEBUG start data={} applied={}", data.display(), shadow.desired_version_applied());
    if let Err(e) = shadow.reapply(integrations.applier.as_ref()) {
        warn!(error = %e, "runtime refused the persisted shadow settings");
    }
    let memory = match CommandMemory::open(&data.join("commands"), config.command_memory) {
        Ok(m) => m,
        Err(e) => {
            // Losing the idempotency record must not stop the table; it is logged loudly.
            eprintln!("DEBUG memory unreadable {e}");
            warn!(error = %e, "command memory unreadable; starting empty");
            persist::remove_dir_if_exists(&data.join("commands"))?;
            CommandMemory::open(&data.join("commands"), config.command_memory)?
        }
    };
    let mut clock = ClockGuard::open(&data.join("clock"), config.clock)?;
    let now = integrations.wall_clock.now_utc();
    let clock_status = clock.observe(&now)?;
    let ota = OtaMachine::open(&data.join("ota"))?;
    let http = match &config.http {
        Some(http_config) => Some((build_http_client(http_config)?, http_config.clone())),
        None => None,
    };
    let syncer = http.as_ref().map(|(client, http_config)| {
        Arc::new(CaseSyncer::new(
            client.clone(),
            http_config.clone(),
            &data.join("cases"),
            config.trust.clone(),
        ))
    });

    let boot_id = CanonicalUuid::random();
    let (requests_tx, requests_rx) = mpsc::channel(64);
    let (jobs_tx, jobs_rx) = mpsc::unbounded_channel();
    let initial_status = AgentStatus {
        boot_id,
        connected: false,
        reconnects_total: 0,
        discarded_total: 0,
        queue_messages: queue.len() as u64,
        queue_bytes: queue.live_bytes(),
        dropped_total: queue.dropped_total(),
        desired_version_applied: shadow.desired_version_applied(),
        reported_published: 0,
        reported_version: 0,
        ota_state: ota.state(),
        clock: clock_status,
        cases: Vec::new(),
        sessions_uploaded: 0,
    };
    let (status_tx, status_rx) = watch::channel(initial_status);
    let backoff = Backoff::new(config.mqtt.backoff, config.mqtt.backoff_seed);
    let started = Instant::now();
    let mut agent = Agent {
        topics,
        boot_id,
        seq: 0,
        started,
        queue,
        shadow,
        memory,
        clock,
        ota,
        http,
        syncer,
        board: CaseBoard::default(),
        backoff,
        link: None,
        retry_at: Some(started),
        ever_connected: false,
        reconnects_total: 0,
        discarded_total: 0,
        reported_dirty: true,
        last_reported: None,
        reported_published: 0,
        reported_version: 0,
        next_telemetry: started,
        next_upload: started,
        jobs: jobs_tx,
        sync: SyncControl::default(),
        uploading: false,
        sessions_uploaded: 0,
        pending_session_logs: 0,
        ota_install_pending: false,
        ota_manifest: None,
        alarms_raised: BTreeSet::new(),
        pending_presence: None,
        connected_at: None,
        status: status_tx,
        integrations,
        config,
    };
    agent.resolve_previous_run()?;
    agent.request_sync(false, None);
    let task = tokio::spawn(agent.run(requests_rx, jobs_rx));
    Ok(AgentHandle {
        requests: requests_tx,
        status: status_rx,
        task,
    })
}

/// What a published packet is, to act on its PUBACK.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tag {
    Queue(u64),
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Connecting,
    Subscribing,
    Ready,
}

struct Link {
    client: AsyncClient,
    pump: JoinHandle<()>,
    phase: Phase,
    /// Tags of publish requests not yet written, in request order.
    unsent: VecDeque<Tag>,
    /// Packet id → tag of publishes waiting for PUBACK.
    by_pkid: HashMap<u16, Tag>,
    /// Queue ids in flight.
    inflight: BTreeSet<u64>,
    /// Highest queue id sent on this connection.
    cursor: Option<u64>,
}

enum ConnEvent {
    Event(Event),
    Error(String),
}

#[derive(Debug)]
enum Job {
    Case(CaseEvent),
    SyncPass {
        summary: PassSummary,
        cmds: Vec<CanonicalUuid>,
    },
    SelfTest {
        cmd_id: CanonicalUuid,
        outcomes: Vec<crate::traits::SelfTestOutcome>,
    },
    Diagnostics {
        cmd_id: CanonicalUuid,
        result: Result<(String, u64), String>,
    },
    OtaDownloaded {
        result: Result<(), (&'static str, String)>,
    },
    OtaStaged {
        result: Result<(), (&'static str, String)>,
    },
    Uploads {
        uploaded: u64,
        pending_after: u64,
    },
}

#[derive(Debug, Default)]
struct SyncControl {
    running: bool,
    requested: Option<bool>,
    waiting: Vec<CanonicalUuid>,
}

enum Step {
    Request(Option<Request>),
    Conn(Option<ConnEvent>),
    Job(Option<Job>),
    Retry,
    Reported,
    Telemetry,
    Upload,
}

struct Agent {
    config: AgentConfig,
    integrations: Integrations,
    topics: Topics,
    boot_id: CanonicalUuid,
    seq: u64,
    started: Instant,
    queue: DiskQueue,
    shadow: Shadow,
    memory: CommandMemory,
    clock: ClockGuard,
    ota: OtaMachine,
    http: Option<(reqwest::Client, HttpConfig)>,
    syncer: Option<Arc<CaseSyncer>>,
    board: CaseBoard,
    backoff: Backoff,
    link: Option<Link>,
    retry_at: Option<Instant>,
    ever_connected: bool,
    reconnects_total: u64,
    discarded_total: u64,
    reported_dirty: bool,
    last_reported: Option<Instant>,
    reported_published: u64,
    reported_version: u64,
    next_telemetry: Instant,
    next_upload: Instant,
    jobs: mpsc::UnboundedSender<Job>,
    sync: SyncControl,
    uploading: bool,
    sessions_uploaded: u64,
    pending_session_logs: u64,
    ota_install_pending: bool,
    ota_manifest: Option<OtaManifest>,
    alarms_raised: BTreeSet<&'static str>,
    pending_presence: Option<Timestamp>,
    connected_at: Option<Timestamp>,
    status: watch::Sender<AgentStatus>,
}

async fn recv_opt<T>(rx: &mut Option<mpsc::UnboundedReceiver<T>>) -> Option<T> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn sleep_opt(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Forwards the events of one connection; ends at the first error or when the agent drops
/// the receiver (which closes the socket without DISCONNECT).
async fn pump(mut eventloop: EventLoop, tx: mpsc::UnboundedSender<ConnEvent>) {
    loop {
        tokio::select! {
            () = tx.closed() => return,
            polled = eventloop.poll() => match polled {
                Ok(event) => {
                    if tx.send(ConnEvent::Event(event)).is_err() {
                        return;
                    }
                }
                Err(e) => {
                    let _ = tx.send(ConnEvent::Error(e.to_string()));
                    return;
                }
            }
        }
    }
}

impl Agent {
    fn now(&self) -> Timestamp {
        self.integrations.wall_clock.now_utc()
    }

    fn clock_status(&mut self) -> ClockStatus {
        let now = self.now();
        let before = self.clock.status();
        let status = match self.clock.observe(&now) {
            Ok(s) => s,
            Err(e) => {
                warn!(error = %e, "clock state not persisted");
                self.clock.status()
            }
        };
        if status != before || !self.alarms_raised.contains("clock_checked") {
            self.alarms_raised.insert("clock_checked");
            self.set_alarm(
                AlarmCode::ClockUnsynchronised,
                !status.is_reliable(),
                &format!("table clock status: {status:?}"),
            );
        }
        status
    }

    // ----------------------------------------------------------------- start-up recovery

    fn resolve_previous_run(&mut self) -> Result<(), AgentError> {
        let ota_cmd = self.ota.cmd_id();
        let now = self.now();
        for (cmd_id, name) in self.memory.interrupted() {
            if Some(cmd_id) == ota_cmd && self.ota.is_busy() {
                continue;
            }
            let _ = name;
            self.respond(
                None,
                commands::failed(
                    cmd_id,
                    detail_code::INTERNAL_ERROR,
                    "the agent restarted before the command finished",
                    &now,
                ),
            );
        }
        let installer = Arc::clone(&self.integrations.installer);
        match self.ota.recover(installer.as_ref())? {
            Recovery::Nothing => {}
            Recovery::Finished(result) => self.finish_ota(result),
            Recovery::ResumeInstall => self.ota_install_pending = true,
        }
        Ok(())
    }

    // ------------------------------------------------------------------------- main loop

    async fn run(
        mut self,
        mut requests: mpsc::Receiver<Request>,
        mut jobs: mpsc::UnboundedReceiver<Job>,
    ) {
        let mut conn_rx: Option<mpsc::UnboundedReceiver<ConnEvent>> = None;
        info!(boot_id = %self.boot_id, device = %self.config.device_id, "agent started");
        loop {
            self.publish_status();
            let retry_at = if self.link.is_none() { self.retry_at } else { None };
            let reported_at = self.reported_due();
            let telemetry_at = self.next_telemetry;
            let upload_at = if self.http.is_some() && !self.uploading {
                Some(self.next_upload)
            } else {
                None
            };
            let step = tokio::select! {
                r = requests.recv() => Step::Request(r),
                e = recv_opt(&mut conn_rx) => Step::Conn(e),
                j = jobs.recv() => Step::Job(j),
                () = sleep_opt(retry_at) => Step::Retry,
                () = sleep_opt(reported_at) => Step::Reported,
                () = tokio::time::sleep_until(telemetry_at) => Step::Telemetry,
                () = sleep_opt(upload_at) => Step::Upload,
            };
            match step {
                Step::Request(None) => {
                    // Every handle was dropped: stop as a graceful shutdown would.
                    self.close_gracefully(&mut conn_rx).await;
                    break;
                }
                Step::Request(Some(Request::Shutdown(done))) => {
                    self.close_gracefully(&mut conn_rx).await;
                    let _ = done.send(());
                    break;
                }
                Step::Request(Some(request)) => self.on_request(request),
                Step::Conn(Some(ConnEvent::Event(event))) => {
                    if !self.on_mqtt_event(event) {
                        self.drop_link(&mut conn_rx, "connection refused");
                    }
                }
                Step::Conn(Some(ConnEvent::Error(message))) => {
                    self.drop_link(&mut conn_rx, &message);
                }
                Step::Conn(None) => self.drop_link(&mut conn_rx, "event loop ended"),
                Step::Job(Some(job)) => self.on_job(job),
                Step::Job(None) => {}
                Step::Retry => conn_rx = self.connect(),
                Step::Reported => self.publish_reported(),
                Step::Telemetry => self.on_telemetry_tick(),
                Step::Upload => self.start_uploads(),
            }
        }
        info!("agent stopped");
    }

    fn publish_status(&mut self) {
        let status = AgentStatus {
            boot_id: self.boot_id,
            connected: self.link.as_ref().is_some_and(|l| l.phase == Phase::Ready),
            reconnects_total: self.reconnects_total,
            discarded_total: self.discarded_total,
            queue_messages: self.queue.len() as u64,
            queue_bytes: self.queue.live_bytes(),
            dropped_total: self.queue.dropped_total(),
            desired_version_applied: self.shadow.desired_version_applied(),
            reported_published: self.reported_published,
            reported_version: self.reported_version,
            ota_state: self.ota.state(),
            clock: self.clock.status(),
            cases: self.board.reported(self.shadow.desired_cases()),
            sessions_uploaded: self.sessions_uploaded,
        };
        self.status.send_if_modified(|current| {
            if *current == status {
                false
            } else {
                *current = status;
                true
            }
        });
    }

    fn on_request(&mut self, request: Request) {
        match request {
            Request::Event(event, reply) => {
                self.enqueue(RecordKind::Event, MqttBody::DeviceEvent(event));
                let _ = reply.send(Ok(()));
            }
            Request::Authorize { case, user, reply } => {
                let clock = self.clock_status();
                let now = self.now();
                let verdict = self
                    .shadow
                    .tickets()
                    .authorize_session(&case, &user, &now, clock);
                if let Err(denial) = &verdict {
                    self.raise(AlarmCode::SessionDenied, Severity::Warning, &denial.to_string());
                }
                let _ = reply.send(verdict);
            }
            Request::ClockSynchronised(reply) => {
                let now = self.now();
                let status = match self.clock.mark_synchronised(&now) {
                    Ok(s) => s,
                    Err(e) => {
                        warn!(error = %e, "clock state not persisted");
                        self.clock.status()
                    }
                };
                self.clock_status();
                let _ = reply.send(status);
            }
            Request::SessionEnded => {
                if self.board.has_removing() {
                    self.request_sync(false, None);
                }
                self.try_install();
                self.next_upload = Instant::now();
                self.mark_reported();
            }
            Request::TelemetryNow => self.on_telemetry_tick(),
            Request::UploadNow => {
                if !self.uploading {
                    self.start_uploads();
                }
            }
            Request::Shutdown(_) => {}
        }
    }

    // ------------------------------------------------------------------------ connection

    fn connect(&mut self) -> Option<mpsc::UnboundedReceiver<ConnEvent>> {
        self.retry_at = None;
        let mqtt = self.config.mqtt.clone();
        let mut options = MqttOptions::new(self.config.device_id.as_str(), mqtt.host.clone(), mqtt.port);
        options
            .set_keep_alive(mqtt.keep_alive)
            .set_clean_session(true)
            .set_inflight(mqtt.inflight_window.saturating_add(8))
            .set_max_packet_size(
                mqtt.max_incoming_packet,
                starkpel_core::mqtt::MAX_PAYLOAD_BYTES + 1024,
            );
        let connected_at = self.now();
        let will = Presence::last_will(connected_at.clone(), self.config.agent_version.clone());
        let will_payload = match self.build(MqttBody::Presence(will)).to_payload() {
            Ok(p) => p,
            Err(e) => {
                warn!(error = %e, "cannot build the will; not connecting");
                self.schedule_retry();
                return None;
            }
        };
        options.set_last_will(LastWill::new(
            self.topics.presence(),
            will_payload,
            QoS::AtLeastOnce,
            true,
        ));
        if let Some(tls) = &mqtt.tls {
            match load_tls(tls) {
                Ok(transport) => {
                    options.set_transport(transport);
                }
                Err(e) => {
                    warn!(error = %e, "TLS files unusable; not connecting");
                    self.schedule_retry();
                    return None;
                }
            }
        }
        let (client, eventloop) = AsyncClient::new(options, 128);
        let (tx, rx) = mpsc::unbounded_channel();
        let pump = tokio::spawn(pump(eventloop, tx));
        self.link = Some(Link {
            client,
            pump,
            phase: Phase::Connecting,
            unsent: VecDeque::new(),
            by_pkid: HashMap::new(),
            inflight: BTreeSet::new(),
            cursor: None,
        });
        self.pending_presence = Some(connected_at);
        debug!(host = %self.config.mqtt.host, port = self.config.mqtt.port, "connecting");
        Some(rx)
    }

    fn schedule_retry(&mut self) {
        let delay = self.backoff.next_delay();
        self.retry_at = Some(Instant::now() + delay);
        debug!(?delay, "reconnect scheduled");
    }

    fn drop_link(&mut self, conn_rx: &mut Option<mpsc::UnboundedReceiver<ConnEvent>>, why: &str) {
        if let Some(link) = self.link.take() {
            link.pump.abort();
            info!(reason = why, "MQTT connection lost");
        }
        *conn_rx = None;
        self.schedule_retry();
    }

    async fn close_gracefully(&mut self, conn_rx: &mut Option<mpsc::UnboundedReceiver<ConnEvent>>) {
        let ready = self.link.as_ref().is_some_and(|l| l.phase == Phase::Ready);
        if ready {
            let connected_at = self.connected_at.clone().unwrap_or_else(|| self.now());
            let presence =
                Presence::graceful_shutdown(connected_at, self.config.agent_version.clone());
            let topic = self.topics.presence();
            if let Ok(payload) = self.build(MqttBody::Presence(presence)).to_payload() {
                self.publish(&topic, true, payload, Tag::Other);
            }
            if let Some(link) = &self.link {
                let _ = link.client.try_disconnect();
            }
            // Wait for the DISCONNECT to be written (bounded).
            let deadline = Instant::now() + Duration::from_secs(3);
            while let Ok(Some(ConnEvent::Event(event))) =
                tokio::time::timeout_at(deadline, recv_opt(conn_rx)).await
            {
                if matches!(event, Event::Outgoing(Outgoing::Disconnect)) {
                    break;
                }
            }
        }
        if let Some(link) = self.link.take() {
            link.pump.abort();
        }
        *conn_rx = None;
    }

    /// Returns false when the connection must be dropped.
    fn on_mqtt_event(&mut self, event: Event) -> bool {
        match event {
            Event::Incoming(Packet::ConnAck(ack)) => {
                if ack.code != ConnectReturnCode::Success {
                    warn!(code = ?ack.code, "broker refused the connection");
                    return false;
                }
                let filters = self
                    .topics
                    .device_subscriptions()
                    .into_iter()
                    .map(|t| SubscribeFilter::new(t, QoS::AtLeastOnce));
                if let Some(link) = &mut self.link {
                    link.phase = Phase::Subscribing;
                    if link.client.try_subscribe_many(filters).is_err() {
                        return false;
                    }
                }
            }
            Event::Incoming(Packet::SubAck(_)) => {
                let Some(link) = &mut self.link else {
                    return true;
                };
                if link.phase != Phase::Subscribing {
                    return true;
                }
                link.phase = Phase::Ready;
                self.backoff.reset();
                if self.ever_connected {
                    self.reconnects_total += 1;
                }
                self.ever_connected = true;
                let connected_at = self.pending_presence.take().unwrap_or_else(|| self.now());
                self.connected_at = Some(connected_at.clone());
                let online = Presence::online(connected_at, self.config.agent_version.clone());
                let topic = self.topics.presence();
                match self.build(MqttBody::Presence(online)).to_payload() {
                    Ok(payload) => {
                        self.publish(&topic, true, payload, Tag::Other);
                    }
                    Err(e) => warn!(error = %e, "presence not built"),
                }
                info!("connected and subscribed");
                // Full reported state on every connection, then the queue.
                self.reported_dirty = true;
                self.last_reported = None;
                self.publish_reported();
                self.drain();
            }
            Event::Incoming(Packet::Publish(p)) => {
                self.on_incoming(&p.topic, &p.payload);
            }
            Event::Incoming(Packet::PubAck(ack)) => {
                let tag = self.link.as_mut().and_then(|l| l.by_pkid.remove(&ack.pkid));
                if let Some(Tag::Queue(id)) = tag {
                    if let Some(link) = &mut self.link {
                        link.inflight.remove(&id);
                    }
                    if let Err(e) = self.queue.ack(id) {
                        warn!(error = %e, id, "queue ack not persisted");
                    }
                    if self.queue.is_empty() {
                        self.set_alarm(AlarmCode::QueueOverflow, false, "queue drained");
                    }
                    self.drain();
                }
            }
            Event::Outgoing(Outgoing::Publish(pkid)) => {
                if let Some(link) = &mut self.link {
                    if let Some(tag) = link.unsent.pop_front() {
                        link.by_pkid.insert(pkid, tag);
                    }
                }
            }
            _ => {}
        }
        true
    }

    fn publish(&mut self, topic: &str, retain: bool, payload: Vec<u8>, tag: Tag) -> bool {
        let Some(link) = &mut self.link else {
            return false;
        };
        match link
            .client
            .try_publish(topic, QoS::AtLeastOnce, retain, payload)
        {
            Ok(()) => {
                link.unsent.push_back(tag);
                true
            }
            Err(e) => {
                eprintln!("DEBUG publish refused {e}");
                debug!(error = %e, "publish request not accepted");
                false
            }
        }
    }

    /// Sends queued records, oldest first, keeping at most `inflight_window` unacknowledged.
    fn drain(&mut self) {
        let window = usize::from(self.config.mqtt.inflight_window.max(1));
        loop {
            let Some(link) = &self.link else { return };
            if link.phase != Phase::Ready || link.inflight.len() >= window {
                return;
            }
            let cursor = link.cursor;
            let Some(record) = self.queue.next_after(cursor, 1).into_iter().next() else {
                return;
            };
            eprintln!("DEBUG drain sends {} {}", record.id, record.topic);
            if !self.publish(&record.topic, false, record.payload, Tag::Queue(record.id)) {
                return;
            }
            if let Some(link) = &mut self.link {
                link.cursor = Some(record.id);
                link.inflight.insert(record.id);
            }
        }
    }

    // ---------------------------------------------------------------------- outgoing data

    fn build(&mut self, body: MqttBody) -> MqttMessage {
        let message = MqttMessage {
            tenant_id: self.config.tenant_id.clone(),
            device_id: self.config.device_id.clone(),
            boot_id: self.boot_id,
            seq: self.seq,
            ts: self.now(),
            body,
        };
        self.seq += 1;
        message
    }

    fn enqueue(&mut self, kind: RecordKind, body: MqttBody) {
        let message = self.build(body);
        let topic = message.topic();
        let payload = match message.to_payload() {
            Ok(p) => p,
            Err(e) => {
                warn!(error = %e, %topic, "message not conforming; not sent");
                eprintln!("DEBUG not conforming {topic}: {e}");
                return;
            }
        };
        match self.queue.push(kind, &topic, &payload) {
            Ok(outcome) => {
                if !outcome.dropped.is_empty() || outcome.id.is_none() {
                    self.set_alarm(
                        AlarmCode::QueueOverflow,
                        true,
                        "offline queue full: oldest telemetry dropped",
                    );
                }
            }
            Err(e) => warn!(error = %e, %topic, "message not queued"),
        }
        self.drain();
    }

    fn respond(&mut self, name: Option<starkpel_core::mqtt::DeviceCommandName>, response: CommandResponse) {
        if let Err(e) = self.memory.record(name, &response) {
            warn!(error = %e, "command memory not persisted");
        }
        self.enqueue(RecordKind::CommandResponse, MqttBody::CommandResponse(response));
    }

    fn raise(&mut self, code: AlarmCode, severity: Severity, message: &str) {
        let session_id = self
            .integrations
            .telemetry
            .health()
            .reported_runtime
            .session_id;
        let event = DeviceEvent::Alarm {
            event_id: CanonicalUuid::random(),
            occurred_at: self.now(),
            code,
            severity,
            state: RaisedCleared::Raised,
            message: alarm_message(message),
            session_id,
        };
        self.enqueue(RecordKind::Event, MqttBody::DeviceEvent(event));
    }

    /// Raised/cleared alarms with state: emits only on change.
    fn set_alarm(&mut self, code: AlarmCode, active: bool, message: &str) {
        let key = code.as_str();
        let was = self.alarms_raised.contains(key);
        if was == active {
            return;
        }
        if active {
            self.alarms_raised.insert(key);
        } else {
            self.alarms_raised.remove(key);
        }
        let event = DeviceEvent::Alarm {
            event_id: CanonicalUuid::random(),
            occurred_at: self.now(),
            code,
            severity: Severity::Warning,
            state: if active {
                RaisedCleared::Raised
            } else {
                RaisedCleared::Cleared
            },
            message: alarm_message(message),
            session_id: None,
        };
        self.enqueue(RecordKind::Event, MqttBody::DeviceEvent(event));
    }

    fn mark_reported(&mut self) {
        self.reported_dirty = true;
    }

    fn reported_due(&self) -> Option<Instant> {
        let ready = self.link.as_ref().is_some_and(|l| l.phase == Phase::Ready);
        if !ready || !self.reported_dirty {
            return None;
        }
        Some(match self.last_reported {
            Some(at) => at + self.config.reported_min_interval,
            None => Instant::now(),
        })
    }

    fn publish_reported(&mut self) {
        let ready = self.link.as_ref().is_some_and(|l| l.phase == Phase::Ready);
        if !ready {
            return;
        }
        let version = match self.shadow.next_reported_version() {
            Ok(v) => v,
            Err(e) => {
                warn!(error = %e, "reported version not persisted; not publishing");
                return;
            }
        };
        let health = self.integrations.telemetry.health();
        let mut tickets = self.shadow.tickets().statuses();
        tickets.truncate(32);
        let reported = ShadowReported {
            version,
            desired_version_applied: self.shadow.desired_version_applied(),
            desired_ignored_fields: self.shadow.ignored_fields().to_vec(),
            desired_error: self.shadow.desired_error().cloned(),
            sim: self.shadow.sim(),
            telemetry: self.shadow.telemetry(),
            cases: self.board.reported(self.shadow.desired_cases()),
            tickets,
            software: self.ota.reported(
                self.config.channel,
                self.integrations.installer.installed_version(),
            ),
            peripheral: health.reported_peripheral,
            runtime: health.reported_runtime,
            storage: ReportedStorage {
                total_bytes: health.disk_total_bytes,
                free_bytes: health.disk_free_bytes.min(health.disk_total_bytes),
                case_store_bytes: self.syncer.as_ref().map_or(0, |s| s.store_bytes()),
                queue_bytes: self.queue.live_bytes(),
                queue_messages: self.queue.len() as u64,
                pending_session_logs: self.pending_session_logs,
            },
        };
        let topic = self.topics.state_reported();
        match self
            .build(MqttBody::ShadowReported(Box::new(reported)))
            .to_payload()
        {
            Ok(payload) => {
                if self.publish(&topic, true, payload, Tag::Other) {
                    self.reported_dirty = false;
                    self.last_reported = Some(Instant::now());
                    self.reported_published += 1;
                    self.reported_version = version;
                }
            }
            Err(e) => warn!(error = %e, "reported state not conforming; not published"),
        }
    }

    fn on_telemetry_tick(&mut self) {
        let period = u64::from(self.shadow.telemetry().period_s.max(1));
        self.next_telemetry = Instant::now() + Duration::from_secs(period);
        self.clock_status();
        let health = self.integrations.telemetry.health();
        let metrics = TelemetryMetrics {
            period_s: self.shadow.telemetry().period_s,
            uptime_s: self.started.elapsed().as_secs(),
            system: health.system,
            runtime: health.runtime,
            tracking: health.tracking,
            peripheral: health.peripheral,
            queue: QueueMetrics {
                pending_messages: self.queue.len() as u64,
                pending_bytes: self.queue.live_bytes(),
                dropped_total: self.queue.dropped_total(),
            },
            mqtt: MqttMetrics {
                reconnects_total: self.reconnects_total,
                discarded_total: self.discarded_total,
            },
        };
        self.enqueue(
            RecordKind::Telemetry,
            MqttBody::TelemetryMetrics(Box::new(metrics)),
        );
        if let Some(latency) = self.integrations.telemetry.latency() {
            self.enqueue(RecordKind::Telemetry, MqttBody::TelemetryLatency(latency));
        }
        self.try_install();
    }

    // ---------------------------------------------------------------------- incoming data

    fn on_incoming(&mut self, topic: &str, payload: &[u8]) {
        let result = self.topics.receive(topic, payload);
        if let Some(input) = DesiredInput::from_received(result.clone(), payload) {
            self.on_desired(input);
            return;
        }
        match result {
            Ok(Received::Message(message)) => match message.body {
                MqttBody::CommandRequest(request) => self.on_command(request),
                other => {
                    // `receive` only lets through what the table consumes.
                    debug!(schema = %other.schema(), "ignored message");
                }
            },
            Ok(Received::RetainedDeletion) => {}
            Err(Rejection::CommandRejected {
                cmd_id,
                code,
                message,
            }) => {
                if let Some(last) = self.memory.lookup(&cmd_id).cloned() {
                    self.enqueue(RecordKind::CommandResponse, MqttBody::CommandResponse(last));
                } else {
                    let now = self.now();
                    self.respond(None, CommandResponse::rejected(cmd_id, code, &message, now));
                }
            }
            Err(rejection) => {
                if rejection.is_counted() {
                    self.discarded_total += 1;
                }
                warn!(%topic, %rejection, "incoming message discarded");
            }
        }
    }

    fn on_desired(&mut self, input: DesiredInput) {
        let ring = match self.config.trust.ring() {
            Ok(r) => r,
            Err(e) => {
                warn!(error = %e, "trust store unusable");
                return;
            }
        };
        let applier = Arc::clone(&self.integrations.applier);
        let outcome = match self.shadow.handle(input, &ring, applier.as_ref()) {
            Ok(o) => o,
            Err(e) => {
                warn!(error = %e, "shadow state not persisted");
                return;
            }
        };
        match &outcome {
            DesiredOutcome::Ignored { version } => debug!(version, "desired ignored"),
            DesiredOutcome::Invalid(e) | DesiredOutcome::ApplyFailed(e) => {
                warn!(version = e.version, code = %e.code, message = %e.message, "desired not applied");
            }
            DesiredOutcome::Applied {
                version,
                rejected_tickets,
            } => {
                info!(version, "desired applied");
                for rejected in rejected_tickets.clone() {
                    self.raise(
                        AlarmCode::TicketRejected,
                        Severity::Warning,
                        &format!("ticket {} rejected: {}", rejected.payload_sha256, rejected.code),
                    );
                }
                self.next_telemetry = self.next_telemetry.min(
                    Instant::now()
                        + Duration::from_secs(u64::from(self.shadow.telemetry().period_s)),
                );
                self.request_sync(false, None);
            }
        }
        if outcome.changes_reported() {
            self.mark_reported();
        }
    }

    // -------------------------------------------------------------------------- commands

    fn on_command(&mut self, request: CommandRequest) {
        let cmd_id = request.cmd_id;
        if let Some(last) = self.memory.lookup(&cmd_id).cloned() {
            debug!(%cmd_id, "duplicate command; republishing last response");
            self.enqueue(RecordKind::CommandResponse, MqttBody::CommandResponse(last));
            return;
        }
        let name = Some(request.command.name());
        let clock = self.clock_status();
        let now = self.now();
        if let Gate::Respond(response) = commands::gate(&request, &now, clock) {
            self.respond(name, response);
            return;
        }
        match request.command {
            DeviceCommand::Ping => {}
            DeviceCommand::SyncCases { reverify } => {
                if self.syncer.is_none() {
                    self.respond(
                        name,
                        commands::rejected(cmd_id, detail_code::INTERNAL_ERROR, "no control-plane HTTP configured", &now),
                    );
                    return;
                }
                self.respond(name, CommandResponse::accepted(cmd_id));
                self.request_sync(reverify, Some(cmd_id));
            }
            DeviceCommand::RunSelfTest { tests } => {
                self.respond(name, CommandResponse::accepted(cmd_id));
                let handler = Arc::clone(&self.integrations.commands);
                let jobs = self.jobs.clone();
                tokio::task::spawn_blocking(move || {
                    let outcomes = handler.run_self_test(&tests);
                    let _ = jobs.send(Job::SelfTest { cmd_id, outcomes });
                });
            }
            DeviceCommand::CollectDiagnostics {
                include_logs,
                max_bytes,
            } => {
                let Some((client, http_config)) = self.http.clone() else {
                    self.respond(
                        name,
                        commands::rejected(cmd_id, detail_code::INTERNAL_ERROR, "no control-plane HTTP configured", &now),
                    );
                    return;
                };
                self.respond(name, CommandResponse::accepted(cmd_id));
                let handler = Arc::clone(&self.integrations.commands);
                let jobs = self.jobs.clone();
                tokio::spawn(async move {
                    let built = tokio::task::spawn_blocking(move || {
                        handler.collect_diagnostics(include_logs, max_bytes)
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r);
                    let result = match built {
                        Ok(archive) => {
                            let sha = starkpel_core::crypto::sha256_hex(&archive);
                            let size = archive.len() as u64;
                            transfer::upload_diagnostics(&client, &http_config, cmd_id, archive)
                                .await
                                .map(|()| (sha, size))
                                .map_err(|e| e.to_string())
                        }
                        Err(e) => Err(e),
                    };
                    let _ = jobs.send(Job::Diagnostics { cmd_id, result });
                });
            }
            DeviceCommand::StartOta { manifest } => {
                let ring = match self.config.trust.ring() {
                    Ok(r) => r,
                    Err(e) => {
                        self.respond(name, commands::rejected(cmd_id, detail_code::INTERNAL_ERROR, &e.to_string(), &now));
                        return;
                    }
                };
                let installed = self.integrations.installer.installed_version();
                let session_active = self
                    .integrations
                    .telemetry
                    .health()
                    .active_session()
                    .is_some();
                let ctx = OtaContext {
                    now: &now,
                    component: OtaComponent::StarkpelEdge,
                    target: &self.config.target,
                    installed_version: &installed,
                    allow_http: self.config.ota_allow_http,
                };
                match self.ota.admit(&manifest, &ring, &ctx, session_active) {
                    Err(rejected) => {
                        self.respond(name, commands::rejected(cmd_id, rejected.code, &rejected.message, &now));
                    }
                    Ok(verified) => {
                        if let Err(e) = self.ota.begin(cmd_id, verified.document.version.clone()) {
                            self.respond(name, commands::rejected(cmd_id, detail_code::INTERNAL_ERROR, &e.to_string(), &now));
                            return;
                        }
                        self.respond(name, CommandResponse::accepted(cmd_id));
                        self.mark_reported();
                        self.start_ota_download(verified.document);
                    }
                }
            }
        }
    }

    fn command_done(&mut self, response: CommandResponse) {
        self.respond(None, response);
    }

    // ------------------------------------------------------------------------- case sync

    fn request_sync(&mut self, reverify: bool, cmd: Option<CanonicalUuid>) {
        let requested = self.sync.requested.unwrap_or(false) || reverify;
        self.sync.requested = Some(requested);
        if let Some(cmd) = cmd {
            self.sync.waiting.push(cmd);
        }
        if !self.sync.running {
            self.start_sync_pass();
        }
    }

    fn start_sync_pass(&mut self) {
        let Some(reverify) = self.sync.requested.take() else {
            return;
        };
        let cmds = std::mem::take(&mut self.sync.waiting);
        let Some(syncer) = self.syncer.clone() else {
            let now = self.now();
            for cmd in cmds {
                self.command_done(commands::failed(cmd, detail_code::INTERNAL_ERROR, "no control-plane HTTP configured", &now));
            }
            return;
        };
        self.sync.running = true;
        let desired = self.shadow.desired_cases().to_vec();
        let in_use = self
            .integrations
            .telemetry
            .health()
            .reported_runtime
            .active_case;
        let jobs = self.jobs.clone();
        tokio::spawn(async move {
            let (events_tx, mut events_rx) = mpsc::unbounded_channel();
            let forward_jobs = jobs.clone();
            let forward = tokio::spawn(async move {
                while let Some(event) = events_rx.recv().await {
                    let _ = forward_jobs.send(Job::Case(event));
                }
            });
            let summary = syncer.run_pass(desired, in_use, reverify, events_tx).await;
            let _ = forward.await;
            let _ = jobs.send(Job::SyncPass { summary, cmds });
        });
    }

    // ----------------------------------------------------------------------------- OTA

    fn start_ota_download(&mut self, manifest: OtaManifest) {
        let dir: PathBuf = self.config.data_dir.join("ota").join("download");
        let client = self.http.as_ref().map(|(c, _)| c.clone());
        let jobs = self.jobs.clone();
        self.ota_manifest = Some(manifest.clone());
        tokio::spawn(async move {
            let result = async {
                let client = client.ok_or((
                    detail_code::DOWNLOAD_FAILED,
                    "no HTTP client configured".to_owned(),
                ))?;
                let _ = tokio::fs::remove_dir_all(&dir).await;
                tokio::fs::create_dir_all(&dir)
                    .await
                    .map_err(|e| (detail_code::STORAGE_FULL, e.to_string()))?;
                for artifact in &manifest.artifacts {
                    let path = artifact_path(&dir, &artifact.name).ok_or((
                        detail_code::PAYLOAD_INVALID,
                        format!("artifact name `{}` not allowed", artifact.name),
                    ))?;
                    transfer::download(&client, &artifact.url, &path, artifact.size_bytes)
                        .await
                        .map_err(|e| {
                            if e.is_storage_full() {
                                (detail_code::STORAGE_FULL, e.to_string())
                            } else {
                                (detail_code::DOWNLOAD_FAILED, e.to_string())
                            }
                        })?;
                }
                Ok(())
            }
            .await;
            let _ = jobs.send(Job::OtaDownloaded { result });
        });
    }

    fn on_ota_downloaded(&mut self, result: Result<(), (&'static str, String)>) {
        if let Err((code, message)) = result {
            self.ota_fail(code, &message);
            return;
        }
        if let Err(e) = self.ota.advance(OtaState::Verifying) {
            warn!(error = %e, "OTA state");
            return;
        }
        self.mark_reported();
        let Some(manifest) = self.ota_manifest.clone() else {
            self.ota_fail(detail_code::INTERNAL_ERROR, "manifest lost");
            return;
        };
        let dir = self.config.data_dir.join("ota").join("download");
        let installer = Arc::clone(&self.integrations.installer);
        let jobs = self.jobs.clone();
        tokio::task::spawn_blocking(move || {
            let result = verify_artifacts(&manifest, &dir)
                .map_err(|e| (e.code, e.message))
                .and_then(|paths| {
                    installer
                        .stage(&manifest, &paths)
                        .map_err(|e| (detail_code::INTERNAL_ERROR, e.0))
                });
            let _ = jobs.send(Job::OtaStaged { result });
        });
    }

    fn on_ota_staged(&mut self, result: Result<(), (&'static str, String)>) {
        if let Err((code, message)) = result {
            self.ota_fail(code, &message);
            return;
        }
        if let Err(e) = self.ota.advance(OtaState::Staged) {
            warn!(error = %e, "OTA state");
            return;
        }
        self.mark_reported();
        self.ota_install_pending = true;
        self.try_install();
    }

    /// Installs a staged update when no session is active ("staged: waits for a moment
    /// without an active session").
    fn try_install(&mut self) {
        if !self.ota_install_pending || self.ota.state() != OtaState::Staged {
            return;
        }
        if self
            .integrations
            .telemetry
            .health()
            .active_session()
            .is_some()
        {
            return;
        }
        self.ota_install_pending = false;
        let installer = Arc::clone(&self.integrations.installer);
        match self.ota.install(installer.as_ref()) {
            Ok(result) => self.finish_ota(result),
            Err(e) => warn!(error = %e, "OTA install"),
        }
    }

    fn ota_fail(&mut self, code: &'static str, message: &str) {
        match self.ota.fail(code, message) {
            Ok(result) => self.finish_ota(result),
            Err(e) => warn!(error = %e, "OTA state"),
        }
    }

    fn finish_ota(&mut self, result: OtaFinal) {
        let _ = std::fs::remove_dir_all(self.config.data_dir.join("ota").join("download"));
        self.ota_manifest = None;
        self.mark_reported();
        let now = self.now();
        let Some(cmd_id) = self.ota.cmd_id() else {
            return;
        };
        let response = match &result {
            OtaFinal::Succeeded { version } => {
                let mut map = Map::new();
                map.insert("version".into(), Value::String(version.to_string()));
                commands::succeeded(cmd_id, "update confirmed", &now).with_result(map)
            }
            OtaFinal::Failed { code, message } => {
                self.raise(AlarmCode::OtaFailed, Severity::Warning, message);
                commands::failed(cmd_id, code, message, &now)
            }
            OtaFinal::RolledBack { message } => {
                self.raise(AlarmCode::OtaFailed, Severity::Warning, message);
                commands::failed(cmd_id, detail_code::ROLLED_BACK, message, &now)
            }
        };
        self.command_done(response);
    }

    // ------------------------------------------------------------------------- uploads

    fn start_uploads(&mut self) {
        self.next_upload = Instant::now() + self.config.session_upload_interval;
        let Some((client, http_config)) = self.http.clone() else {
            return;
        };
        self.uploading = true;
        let source = Arc::clone(&self.integrations.sessions);
        let jobs = self.jobs.clone();
        tokio::spawn(async move {
            let lister = Arc::clone(&source);
            let pending = tokio::task::spawn_blocking(move || lister.pending())
                .await
                .unwrap_or_default();
            let mut uploaded = 0u64;
            for log in &pending {
                match transfer::upload_session_log(&client, &http_config, source.as_ref(), log).await {
                    Ok(()) => uploaded += 1,
                    Err(e) => warn!(session = %log.session_id, error = %e, "session upload failed; will retry"),
                }
            }
            let pending_after = pending.len() as u64 - uploaded;
            let _ = jobs.send(Job::Uploads {
                uploaded,
                pending_after,
            });
        });
    }

    // ---------------------------------------------------------------------------- jobs

    fn on_job(&mut self, job: Job) {
        eprintln!("DEBUG job {job:?}");
        match job {
            Job::Case(event) => {
                if let CaseEvent::Failed { case, failure } = &event {
                    warn!(case = %case.case_id, version = case.case_version, code = %failure.code, message = %failure.message, "case sync failed");
                    if failure.verification {
                        let message = format!(
                            "case {} v{} rejected: {} ({})",
                            case.case_id, case.case_version, failure.code, failure.message
                        );
                        self.raise(AlarmCode::CaseVerificationFailed, Severity::Warning, &message);
                    }
                }
                self.board.apply(&event);
                self.mark_reported();
            }
            Job::SyncPass { summary, cmds } => {
                self.sync.running = false;
                let now = self.now();
                for cmd in cmds {
                    let mut result = Map::new();
                    result.insert("synced".into(), json!(summary.synced));
                    result.insert("failed".into(), json!(summary.failed));
                    let response = match summary.first_error {
                        None => commands::succeeded(cmd, "all desired cases synced", &now),
                        Some(code) => commands::failed(
                            cmd,
                            code.as_str(),
                            &format!("{} case(s) failed", summary.failed),
                            &now,
                        ),
                    };
                    self.command_done(response.with_result(result));
                }
                if self.sync.requested.is_some() {
                    self.start_sync_pass();
                }
            }
            Job::SelfTest { cmd_id, outcomes } => {
                let now = self.now();
                let mut tests = Map::new();
                for o in &outcomes {
                    tests.insert(
                        o.test.as_str().to_owned(),
                        Value::String(if o.passed { "pass" } else { "fail" }.to_owned()),
                    );
                }
                let mut result = Map::new();
                result.insert("tests".into(), Value::Object(tests));
                let failed: Vec<&str> = outcomes
                    .iter()
                    .filter(|o| !o.passed)
                    .map(|o| o.test.as_str())
                    .collect();
                let response = if failed.is_empty() {
                    commands::succeeded(cmd_id, "all checks passed", &now)
                } else {
                    let message = format!("failed checks: {}", failed.join(", "));
                    self.raise(AlarmCode::SelfTestFailed, Severity::Warning, &message);
                    commands::failed(cmd_id, detail_code::SELF_TEST_FAILED, &message, &now)
                };
                self.command_done(response.with_result(result));
            }
            Job::Diagnostics { cmd_id, result } => {
                let now = self.now();
                let response = match result {
                    Ok((sha, size)) => {
                        let mut map = Map::new();
                        map.insert("archive_sha256".into(), Value::String(sha));
                        map.insert("size_bytes".into(), json!(size));
                        commands::succeeded(cmd_id, "diagnostics uploaded", &now).with_result(map)
                    }
                    Err(message) => {
                        commands::failed(cmd_id, detail_code::INTERNAL_ERROR, &message, &now)
                    }
                };
                self.command_done(response);
            }
            Job::OtaDownloaded { result } => self.on_ota_downloaded(result),
            Job::OtaStaged { result } => self.on_ota_staged(result),
            Job::Uploads {
                uploaded,
                pending_after,
            } => {
                self.uploading = false;
                self.sessions_uploaded += uploaded;
                if self.pending_session_logs != pending_after {
                    self.pending_session_logs = pending_after;
                    self.mark_reported();
                }
            }
        }
    }
}

fn alarm_message(text: &str) -> String {
    let clipped = clip_message(text);
    if clipped.is_empty() {
        "alarm".to_owned()
    } else {
        clipped
    }
}

fn load_tls(tls: &crate::config::TlsFiles) -> Result<Transport, String> {
    let read = |p: &PathBuf| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let ca = read(&tls.ca_pem)?;
    let client_auth = match (&tls.client_cert_pem, &tls.client_key_pem) {
        (Some(cert), Some(key)) => Some((read(cert)?, read(key)?)),
        (None, None) => None,
        _ => return Err("client certificate and key must be given together".into()),
    };
    Ok(Transport::tls(ca, client_auth, None))
}
