//! Output fan-out (`out-ws` side of Q7 in `docs/07`): what the real-time loop produced goes,
//! through one bounded channel, to a task that distributes it to the WebSocket connections.
//!
//! Each connection has its own queues (`specs/ws-protocol.md`, section 4.3):
//! - a **reliable** queue for `event`, `error`, `pong`, `latency_report` and
//!   `SURFACE_TOPOLOGY`, never dropped; when it holds more than [`RELIABLE_CAPACITY`]
//!   messages the connection is closed with `error` `internal`;
//! - a **latest frame** slot (`PARTICLE_POSITIONS` + `scene_state`): a newer frame replaces one
//!   not yet sent, and the replaced frame is counted as dropped.
//!
//! The text of `data` is serialised once per message here; each connection's writer only
//! wraps it in its own envelope (`seq`, `t_ns`).

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::body::Bytes;
use starkpel_core::common::{CaseRef, CommandOrigin, SupervisorState};
use starkpel_core::ids::SessionId;
use starkpel_core::mqtt::TelemetryLatency;
use starkpel_core::peripheral::PeripheralInputs;
use starkpel_core::ws::binary::{encode_particle_positions, encode_surface_topology};
use starkpel_core::ws::{BinaryChannels, LatencyReport, WsError, WsErrorCode, WsEvent};
use tokio::sync::{watch, Notify};
use tracing::warn;

use crate::inputs::Frame;

/// Identifier of a WebSocket connection (unique within the process).
pub type ConnId = u64;

/// Messages a connection may hold in its reliable queue (`specs/ws-protocol.md`, 4.3).
pub const RELIABLE_CAPACITY: usize = 256;

/// One tick's output, as the loop hands it to the fan-out.
#[derive(Debug, Clone)]
pub struct TickOut {
    /// Tick of the outputs.
    pub tick: u64,
    /// The frame, if one was produced.
    pub frame: Option<Frame>,
    /// Events, in order, with the connection that sent the command for `command_result`
    /// events of origin `ws`.
    pub events: Vec<(WsEvent, Option<ConnId>)>,
}

/// State the loop publishes about once per second (agent telemetry, self-test).
#[derive(Debug, Clone, PartialEq)]
pub struct RtStatus {
    /// Tick.
    pub tick: u64,
    /// Supervisor state.
    pub state: SupervisorState,
    /// Active session.
    pub session_id: Option<SessionId>,
    /// Loaded case.
    pub case: Option<CaseRef>,
    /// Effective peripheral levels.
    pub peripheral: PeripheralInputs,
    /// Latency summary for the agent.
    pub telemetry: Option<TelemetryLatency>,
}

/// The surface of the loaded case and its particle positions, published by the loop when the
/// case is loaded (the simulation may still be inactive): a client that connects receives
/// them (`specs/ws-protocol.md`, binary frames: «al conectar»).
#[derive(Debug, Clone)]
pub struct SurfaceSnapshot {
    /// Tick of the snapshot.
    pub tick: u64,
    /// Surface topology version.
    pub version: u32,
    /// Surface triangle indices, three per triangle.
    pub indices: Arc<[u32]>,
    /// Particle positions.
    pub positions: Arc<[[f32; 3]]>,
}

/// What travels from the loop to the fan-out.
#[derive(Debug, Clone)]
pub enum OutItem {
    /// A tick's frame and events.
    Tick(Box<TickOut>),
    /// The case surface at load time.
    Surface(Box<SurfaceSnapshot>),
    /// `latency_report` (1 Hz).
    Latency(Box<LatencyReport>),
    /// Status snapshot (about 1 Hz).
    Status(Box<RtStatus>),
}

impl OutItem {
    /// Whether losing this item breaks a guarantee of the protocol (events, topology,
    /// latency reports must not be dropped).
    #[must_use]
    pub fn is_reliable(&self) -> bool {
        match self {
            OutItem::Tick(t) => {
                !t.events.is_empty() || t.frame.as_ref().is_some_and(|f| f.topology.is_some())
            }
            OutItem::Latency(_) | OutItem::Surface(_) => true,
            OutItem::Status(_) => false,
        }
    }
}

/// A text message whose `data` is already serialised.
#[derive(Debug, Clone)]
pub struct TextOut {
    /// `type` of the envelope.
    pub type_name: &'static str,
    /// JSON text of `data`.
    pub data: Arc<str>,
}

/// One item of a connection's reliable queue.
#[derive(Debug, Clone)]
pub enum Outgoing {
    /// Text message.
    Text(TextOut),
    /// Binary frame.
    Binary(Bytes),
}

/// A frame ready to send: the binary positions (if any) and the `scene_state` data.
#[derive(Debug)]
pub struct FramePacket {
    /// Tick.
    pub tick: u64,
    /// Encoded `PARTICLE_POSITIONS`, when the simulation is active.
    pub positions: Option<Bytes>,
    /// JSON text of the `scene_state` data.
    pub scene_state: Arc<str>,
}

#[derive(Debug, Default)]
struct ConnQueue {
    active: bool,
    binary: Option<BinaryChannels>,
    reliable: VecDeque<Outgoing>,
    frame: Option<Arc<FramePacket>>,
    fatal: Option<WsError>,
    frames_sent: u64,
    frames_dropped: u64,
}

/// Counters of one connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ConnStats {
    /// Connection.
    pub id: ConnId,
    /// Frames handed to the socket.
    pub frames_sent: u64,
    /// Frames replaced before they could be sent.
    pub frames_dropped: u64,
    /// Messages waiting in the reliable queue.
    pub reliable_len: usize,
}

/// One connection as the fan-out sees it.
#[derive(Debug)]
pub struct Conn {
    /// Identifier.
    pub id: ConnId,
    queue: Mutex<ConnQueue>,
    /// Woken when something was queued.
    pub notify: Notify,
    /// Set to true to close the connection (fatal error, shutdown).
    pub closing: watch::Sender<bool>,
}

impl Conn {
    fn lock(&self) -> MutexGuard<'_, ConnQueue> {
        self.queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Queues a reliable message (from the connection's own reader: `error`, `pong`,
    /// `hello`). Returns false when the queue overflowed (the connection is being closed).
    pub fn push_reliable(&self, item: Outgoing) -> bool {
        let ok = {
            let mut q = self.lock();
            push_reliable(&mut q, item)
        };
        self.after_push(ok);
        ok
    }

    fn after_push(&self, ok: bool) {
        self.notify.notify_one();
        if !ok {
            self.closing.send_replace(true);
        }
    }

    /// Takes what is ready to send: the reliable messages, then the latest frame.
    #[must_use]
    pub fn take_batch(&self) -> (Vec<Outgoing>, Option<Arc<FramePacket>>, Option<WsError>) {
        let mut q = self.lock();
        let reliable: Vec<Outgoing> = q.reliable.drain(..).collect();
        let frame = q.frame.take();
        if frame.is_some() {
            q.frames_sent += 1;
        }
        (reliable, frame, q.fatal.take())
    }

    /// Queues a fatal error: the writer sends what is queued, the error and a close frame,
    /// then the connection ends.
    pub fn set_fatal(&self, error: WsError) {
        {
            let mut q = self.lock();
            q.frame = None;
            if q.fatal.is_none() {
                q.fatal = Some(error);
            }
        }
        self.notify.notify_one();
    }

    /// Takes a pending fatal error (the writer, when it is told to close).
    #[must_use]
    pub fn take_fatal(&self) -> Option<WsError> {
        self.lock().fatal.take()
    }

    /// The binary channels granted at `hello`.
    #[must_use]
    pub fn binary(&self) -> Option<BinaryChannels> {
        self.lock().binary
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> ConnStats {
        let q = self.lock();
        ConnStats {
            id: self.id,
            frames_sent: q.frames_sent,
            frames_dropped: q.frames_dropped,
            reliable_len: q.reliable.len(),
        }
    }
}

fn push_reliable(q: &mut ConnQueue, item: Outgoing) -> bool {
    if q.fatal.is_some() {
        return false;
    }
    if q.reliable.len() >= RELIABLE_CAPACITY {
        q.reliable.clear();
        q.frame = None;
        q.fatal = Some(WsError::new(
            WsErrorCode::Internal,
            "the client does not read: event queue full",
            None,
        ));
        return false;
    }
    q.reliable.push_back(item);
    true
}

/// The copy of an event for the one connection it concerns (`command_result` with `ref_seq`).
type PrivateCopy = (ConnId, Arc<str>);

#[derive(Debug, Default)]
struct HubState {
    conns: BTreeMap<ConnId, Arc<Conn>>,
    latest_frame: Option<Arc<FramePacket>>,
    latest_topology: Option<Bytes>,
    latest_positions: Option<Bytes>,
    latest_status: Option<RtStatus>,
    latest_latency: Option<LatencyReport>,
}

/// The fan-out.
#[derive(Debug, Default)]
pub struct Hub {
    state: Mutex<HubState>,
    next_id: AtomicU64,
    frames_dropped: AtomicU64,
    events_sent: AtomicU64,
    closed_slow: AtomicU64,
}

fn text(type_name: &'static str, data: String) -> Outgoing {
    Outgoing::Text(TextOut {
        type_name,
        data: data.into(),
    })
}

impl Hub {
    /// An empty fan-out.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, HubState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Registers a connection (inactive until [`Hub::activate`]).
    pub fn register(&self) -> Arc<Conn> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (closing, _) = watch::channel(false);
        let conn = Arc::new(Conn {
            id,
            queue: Mutex::new(ConnQueue::default()),
            notify: Notify::new(),
            closing,
        });
        self.lock().conns.insert(id, Arc::clone(&conn));
        conn
    }

    /// The connection said `hello`: queue `hello`, the current topology and positions (if the
    /// client wants them) and the latest frame, then start receiving the broadcast.
    pub fn activate(&self, conn: &Conn, hello_data: String, binary: BinaryChannels) {
        let state = self.lock();
        let ok = {
            let mut q = conn.lock();
            q.binary = Some(binary);
            let mut ok = push_reliable(&mut q, text("hello", hello_data));
            if binary.surface_topology {
                if let Some(t) = &state.latest_topology {
                    ok &= push_reliable(&mut q, Outgoing::Binary(t.clone()));
                }
            }
            // The latest frame carries positions while the simulation is active; otherwise
            // the client gets the latest known positions once.
            let frame_has_positions = state
                .latest_frame
                .as_ref()
                .is_some_and(|f| f.positions.is_some());
            if binary.particle_positions && !frame_has_positions {
                if let Some(p) = &state.latest_positions {
                    ok &= push_reliable(&mut q, Outgoing::Binary(p.clone()));
                }
            }
            q.frame.clone_from(&state.latest_frame);
            q.active = true;
            ok
        };
        drop(state);
        conn.after_push(ok);
    }

    /// Forgets a connection.
    pub fn unregister(&self, id: ConnId) {
        self.lock().conns.remove(&id);
    }

    /// Closes every connection (shutdown, case change): `closing` is set.
    pub fn close_all(&self) {
        for conn in self.lock().conns.values() {
            conn.closing.send_replace(true);
        }
    }

    /// Distributes one item of the loop.
    pub fn publish(&self, item: OutItem) {
        match item {
            OutItem::Tick(t) => self.publish_tick(*t),
            OutItem::Latency(report) => {
                let data = serde_json::to_string(&*report).unwrap_or_default();
                let mut state = self.lock();
                state.latest_latency = Some(*report);
                let msg = text("latency_report", data);
                self.broadcast(&state, |_, _| Some(msg.clone()));
            }
            OutItem::Status(status) => self.lock().latest_status = Some(*status),
            OutItem::Surface(surface) => self.publish_surface(&surface),
        }
    }

    fn publish_surface(&self, s: &SurfaceSnapshot) {
        let topology = match encode_surface_topology(s.tick, s.version, &s.indices) {
            Ok(bytes) => Bytes::from(bytes),
            Err(e) => {
                warn!(error = %e, "surface topology not encodable");
                return;
            }
        };
        let positions = match encode_particle_positions(s.tick, s.version, &s.positions) {
            Ok(bytes) => Bytes::from(bytes),
            Err(e) => {
                warn!(error = %e, "particle positions not encodable");
                return;
            }
        };
        let mut state = self.lock();
        state.latest_topology = Some(topology.clone());
        state.latest_positions = Some(positions);
        self.broadcast(&state, |_, binary| {
            binary
                .is_some_and(|b| b.surface_topology)
                .then(|| Outgoing::Binary(topology.clone()))
        });
    }

    fn broadcast(
        &self,
        state: &HubState,
        mut item_for: impl FnMut(ConnId, Option<BinaryChannels>) -> Option<Outgoing>,
    ) {
        for conn in state.conns.values() {
            let ok = {
                let mut q = conn.lock();
                if !q.active {
                    continue;
                }
                match item_for(conn.id, q.binary) {
                    Some(item) => push_reliable(&mut q, item),
                    None => continue,
                }
            };
            if !ok {
                self.closed_slow.fetch_add(1, Ordering::Relaxed);
                warn!(
                    conn = conn.id,
                    "closing a connection whose event queue is full"
                );
            }
            conn.after_push(ok);
        }
    }

    fn publish_tick(&self, t: TickOut) {
        // Serialise once.
        let mut topology = None;
        let mut packet = None;
        if let Some(frame) = &t.frame {
            // The binaries carry the tick of the `scene_state` they go with (ws-protocol §8:
            // the three messages of a frame have the same tick).
            let frame_tick = frame.scene_state.tick;
            if let Some((version, indices)) = &frame.topology {
                match encode_surface_topology(frame_tick, *version, indices) {
                    Ok(bytes) => topology = Some(Bytes::from(bytes)),
                    Err(e) => warn!(error = %e, "surface topology not encodable"),
                }
            }
            let positions = frame.particles.as_ref().and_then(|p| {
                encode_particle_positions(frame_tick, frame.scene_state.sim.topology_version, p)
                    .map_err(|e| warn!(error = %e, "particle positions not encodable"))
                    .ok()
                    .map(Bytes::from)
            });
            match serde_json::to_string(&frame.scene_state) {
                Ok(json) => {
                    packet = Some(Arc::new(FramePacket {
                        tick: frame_tick,
                        positions,
                        scene_state: json.into(),
                    }));
                }
                Err(e) => warn!(error = %e, "scene_state not serialisable"),
            }
        }
        // Events: one text for everybody, and for `command_result` of origin `ws` a copy with
        // `ref_seq` for the connection that sent the command (`null` for the others).
        let mut events: Vec<(Arc<str>, Option<PrivateCopy>)> = Vec::new();
        for (event, origin_conn) in &t.events {
            let with_ref = serde_json::to_string(event).unwrap_or_default();
            match (event, origin_conn) {
                (WsEvent::CommandResult(r), origin) if r.origin == CommandOrigin::Ws => {
                    let mut anonymous = r.clone();
                    anonymous.ref_seq = None;
                    let public = serde_json::to_string(&WsEvent::CommandResult(anonymous))
                        .unwrap_or_default();
                    events.push((public.into(), origin.map(|c| (c, with_ref.into()))));
                }
                _ => events.push((with_ref.into(), None)),
            }
        }
        self.events_sent
            .fetch_add(events.len() as u64, Ordering::Relaxed);
        let mut state = self.lock();
        if let Some(bytes) = &topology {
            state.latest_topology = Some(bytes.clone());
        }
        if let Some(p) = &packet {
            if let Some(bytes) = &p.positions {
                state.latest_positions = Some(bytes.clone());
            }
            state.latest_frame = Some(Arc::clone(p));
        }
        for conn in state.conns.values() {
            let ok = {
                let mut q = conn.lock();
                if !q.active {
                    continue;
                }
                let binary = q.binary.unwrap_or(BinaryChannels {
                    particle_positions: false,
                    surface_topology: false,
                });
                let mut ok = true;
                if binary.surface_topology {
                    if let Some(bytes) = &topology {
                        ok &= push_reliable(&mut q, Outgoing::Binary(bytes.clone()));
                    }
                }
                for (public, private) in &events {
                    let data = match private {
                        Some((id, data)) if *id == conn.id => Arc::clone(data),
                        _ => Arc::clone(public),
                    };
                    ok &= push_reliable(
                        &mut q,
                        Outgoing::Text(TextOut {
                            type_name: "event",
                            data,
                        }),
                    );
                }
                if ok {
                    if let Some(p) = &packet {
                        if q.frame.replace(Arc::clone(p)).is_some() {
                            q.frames_dropped += 1;
                            self.frames_dropped.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                ok
            };
            if !ok {
                self.closed_slow.fetch_add(1, Ordering::Relaxed);
                warn!(
                    conn = conn.id,
                    "closing a connection whose event queue is full"
                );
            }
            conn.after_push(ok);
        }
    }

    /// Latest status of the loop.
    #[must_use]
    pub fn latest_status(&self) -> Option<RtStatus> {
        self.lock().latest_status.clone()
    }

    /// Latest `latency_report`.
    #[must_use]
    pub fn latest_latency(&self) -> Option<LatencyReport> {
        self.lock().latest_latency.clone()
    }

    /// Connections and their counters.
    #[must_use]
    pub fn conn_stats(&self) -> Vec<ConnStats> {
        self.lock().conns.values().map(|c| c.stats()).collect()
    }

    /// Number of connections.
    #[must_use]
    pub fn conn_count(&self) -> usize {
        self.lock().conns.len()
    }

    /// Frames replaced before being sent, all connections.
    #[must_use]
    pub fn frames_dropped(&self) -> u64 {
        self.frames_dropped.load(Ordering::Relaxed)
    }

    /// Connections closed because their reliable queue overflowed.
    #[must_use]
    pub fn closed_slow(&self) -> u64 {
        self.closed_slow.load(Ordering::Relaxed)
    }
}
