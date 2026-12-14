//! HTTP and WebSocket server (`out-ws`, axum) of `specs/ws-protocol.md`: `GET /healthz`,
//! `GET /api/v1/case/manifest`, `GET /api/v1/case/blobs/{name}` and `GET /ws/v1`.
//!
//! Each WebSocket connection has a reader task (validation, roles, simulated inputs,
//! commands, rate limits) and a writer task, the only one that writes to the socket and
//! assigns `seq`, so `seq` has no gaps. Neither ever blocks the real-time loop: inputs go to
//! bounded queues, outputs come from the fan-out ([`super::hub`]).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use sha2::{Digest, Sha256};
use starkpel_core::command::RuntimeCommand;
use starkpel_core::common::CommandOrigin;
use starkpel_core::ids::UserId;
use starkpel_core::time::Clock;
use starkpel_core::ws::{
    decode_client_frame, BinaryChannels, ClientBody, ClientHello, ClientMessage, ConnectionRole,
    InputPolicy, ServerHello, WsError, WsErrorCode,
};
use starkpel_scene::CaseData;
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{debug, info, warn};

use crate::inputs::{CommandInput, IngressFrame};

use super::hub::{Conn, ConnId, FramePacket, Hub, Outgoing, TextOut};
use super::peripheral::SimSwitches;
use super::queues::{HandQueue, PeripheralMailbox, RtStats};
use super::rt::QueuedCommand;

/// Time a client has to send `hello`.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// Non-fatal errors tolerated within [`ERROR_WINDOW`] before `rate_limited`.
pub const MAX_ERRORS_IN_WINDOW: usize = 16;
/// Window of the error rate limit.
pub const ERROR_WINDOW: Duration = Duration::from_secs(10);
/// Window over which the `hand_frame` rate is judged "sustained" (provisional design value).
pub const HAND_RATE_WINDOW: Duration = Duration::from_secs(2);
/// `hand_frame` messages allowed per second, sustained over [`HAND_RATE_WINDOW`].
pub const MAX_HAND_FRAMES_PER_S: usize = 240;
/// Largest message the WebSocket layer reads at all. Text messages above the protocol limit
/// (262 144 bytes) but below this one are answered with `message_too_large`; larger ones
/// make the WebSocket layer drop the connection without an `error` message.
pub const TRANSPORT_MESSAGE_LIMIT: usize = 1024 * 1024;
/// Longest wait for the agent's answer to a `start_session`.
pub const AUTHORIZE_TIMEOUT: Duration = Duration::from_secs(3);

/// Where `peripheral_state` messages go.
#[derive(Debug, Clone)]
pub enum PeripheralSink {
    /// Straight into the mailbox (simulated peripheral without the serial protocol).
    Mailbox(Arc<PeripheralMailbox>),
    /// To the switches of the node simulated in Rust (through the serial protocol).
    SimNode(Arc<SimSwitches>),
    /// Not accepted.
    None,
}

/// Everything the handlers share.
pub struct ServerState {
    /// Fan-out.
    pub hub: Arc<Hub>,
    /// Runtime clock.
    pub clock: Arc<dyn Clock>,
    /// Loop counters.
    pub stats: Arc<RtStats>,
    /// Loaded case.
    pub case: Option<Arc<CaseData>>,
    /// Its directory.
    pub bundle_dir: Option<PathBuf>,
    /// Server `hello` without the per-connection members (`granted_role`, `binary`).
    pub hello: ServerHello,
    /// Q1.
    pub hands: Arc<HandQueue>,
    /// Where `peripheral_state` goes.
    pub peripheral: PeripheralSink,
    /// Q3.
    pub commands: SyncSender<QueuedCommand>,
    /// The `controller` connection.
    pub controller: Mutex<Option<ConnId>>,
    /// Connection limit.
    pub max_connections: usize,
    /// Open connections.
    pub open: AtomicUsize,
    /// `hand_frame` dropped for a non-increasing `frame_id`.
    pub stale_hand_frames: AtomicU64,
    /// `true` once the process is shutting down.
    pub shutdown: watch::Receiver<bool>,
    /// Ticket check of `start_session` (IoT agent); `None` without an agent.
    pub authorizer: Option<mpsc::Sender<AuthRequest>>,
    /// Operator named by the last `set_operator` a controller sent.
    pub operator: Mutex<Option<UserId>>,
}

/// A `start_session` waiting for the ticket check of the agent.
#[derive(Debug)]
pub struct AuthRequest {
    /// Operator the controller named, if any.
    pub operator: Option<UserId>,
    /// The command to queue once the permit is set.
    pub command: QueuedCommand,
    /// Answered when the command is queued.
    pub done: oneshot::Sender<()>,
}

impl ServerState {
    fn inputs(&self) -> InputPolicy {
        self.hello.inputs
    }
}

/// The router.
pub fn router(state: Arc<ServerState>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/v1/case/manifest", get(manifest))
        .route("/api/v1/case/blobs/{name}", get(blob))
        .route("/ws/v1", get(ws_upgrade))
        .with_state(state)
}

fn json_response(status: StatusCode, body: &'static str) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

async fn healthz(State(state): State<Arc<ServerState>>) -> Response {
    let running = state.stats.running.load(Ordering::Relaxed);
    let last = state.stats.last_tick_ns.load(Ordering::Relaxed);
    let now = state.clock.now().0;
    if running && now.saturating_sub(last) < 1_000_000_000 {
        json_response(StatusCode::OK, r#"{"status":"ok"}"#)
    } else {
        json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            r#"{"status":"unavailable"}"#,
        )
    }
}

async fn manifest(State(state): State<Arc<ServerState>>) -> Response {
    match &state.case {
        Some(case) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            Bytes::copy_from_slice(case.manifest_bytes()),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `^[a-z0-9][a-z0-9_.-]{0,63}$` of the protocol.
fn valid_blob_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    !bytes.is_empty()
        && bytes.len() <= 64
        && allowed(bytes[0])
        && bytes[1..]
            .iter()
            .all(|&b| allowed(b) || b == b'_' || b == b'.' || b == b'-')
}

async fn blob(State(state): State<Arc<ServerState>>, Path(name): Path<String>) -> Response {
    // Only names of the manifest are served, from the path the verified manifest gives;
    // nothing taken from the request touches the file system.
    if !valid_blob_name(&name) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (Some(case), Some(dir)) = (&state.case, &state.bundle_dir) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(descriptor) = case
        .manifest()
        .blobs
        .iter()
        .find(|(k, _)| k.as_str() == name)
        .map(|(_, b)| b.clone())
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let path = dir.join(&descriptor.path);
    match tokio::fs::read(&path).await {
        Ok(bytes)
            if bytes.len() as u64 == descriptor.byte_length
                && hex::encode(Sha256::digest(&bytes)) == descriptor.sha256.to_string() =>
        {
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/octet-stream")],
                Bytes::from(bytes),
            )
                .into_response()
        }
        Ok(_) => {
            warn!(blob = %name, "blob no longer matches the verified manifest; not served");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(e) => {
            warn!(blob = %name, error = %e, "blob unreadable");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn ws_upgrade(State(state): State<Arc<ServerState>>, ws: WebSocketUpgrade) -> Response {
    if state.open.load(Ordering::Relaxed) >= state.max_connections || *state.shutdown.borrow() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    ws.max_message_size(TRANSPORT_MESSAGE_LIMIT)
        .max_frame_size(TRANSPORT_MESSAGE_LIMIT)
        .on_upgrade(move |socket| connection(socket, state))
}

async fn connection(socket: WebSocket, state: Arc<ServerState>) {
    state.open.fetch_add(1, Ordering::Relaxed);
    let conn = state.hub.register();
    debug!(conn = conn.id, "connection opened");
    let (sink, stream) = socket.split();
    let mut writer = tokio::spawn(writer_task(
        sink,
        Arc::clone(&conn),
        Arc::clone(&state.clock),
    ));
    let mut reader = Reader {
        state: Arc::clone(&state),
        conn: Arc::clone(&conn),
        hello: None,
        last_frame_id: None,
        errors: VecDeque::new(),
        hand_times: VecDeque::new(),
    };
    let end = reader.run(stream).await;
    // Leave the controller seat; simulated inputs of a closed controller are lost.
    let was_controller = {
        let mut c = state
            .controller
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *c == Some(conn.id) {
            *c = None;
            true
        } else {
            false
        }
    };
    if was_controller {
        match &state.peripheral {
            PeripheralSink::Mailbox(m) => m.disconnect(),
            PeripheralSink::SimNode(s) => s.release(),
            PeripheralSink::None => {}
        }
    }
    // After a fatal error the writer sends it and the close frame, then ends by itself.
    let mut finished = false;
    if end == End::Fatal {
        finished = tokio::time::timeout(Duration::from_secs(2), &mut writer)
            .await
            .is_ok();
    }
    conn.closing.send_replace(true);
    if !finished
        && tokio::time::timeout(Duration::from_secs(2), &mut writer)
            .await
            .is_err()
    {
        writer.abort();
    }
    state.hub.unregister(conn.id);
    state.open.fetch_sub(1, Ordering::Relaxed);
    debug!(conn = conn.id, "connection closed");
}

fn envelope(type_name: &str, seq: u64, t_ns: u64, data: &str) -> String {
    format!(r#"{{"type":"{type_name}","seq":{seq},"t_ns":{t_ns},"data":{data}}}"#)
}

fn error_text(err: &WsError) -> TextOut {
    TextOut {
        type_name: "error",
        data: serde_json::to_string(err).unwrap_or_default().into(),
    }
}

/// The only task that writes to the socket: assigns `seq`, wraps the prepared `data`, sends
/// the reliable queue and then the latest frame. On a fatal error it sends the error and a
/// close frame with the code of the protocol; when told to close, a close frame `1001`.
async fn writer_task(
    mut sink: SplitSink<WebSocket, Message>,
    conn: Arc<Conn>,
    clock: Arc<dyn Clock>,
) {
    let mut closing = conn.closing.subscribe();
    let mut seq: u64 = 0;
    let mut wrap = |t: &TextOut| {
        let text = envelope(t.type_name, seq, clock.now().0, &t.data);
        seq += 1;
        Message::Text(Utf8Bytes::from(text))
    };
    loop {
        let (reliable, frame, mut fatal) = conn.take_batch();
        let mut messages: Vec<Message> = Vec::with_capacity(reliable.len() + 2);
        for item in &reliable {
            messages.push(match item {
                Outgoing::Text(t) => wrap(t),
                Outgoing::Binary(b) => Message::Binary(b.clone()),
            });
        }
        if fatal.is_none() {
            if let Some(f) = frame.as_deref() {
                let FramePacket {
                    positions,
                    scene_state,
                    ..
                } = f;
                let wants_positions = conn.binary().is_some_and(|b| b.particle_positions);
                if let (Some(p), true) = (positions, wants_positions) {
                    messages.push(Message::Binary(p.clone()));
                }
                messages.push(wrap(&TextOut {
                    type_name: "scene_state",
                    data: Arc::clone(scene_state),
                }));
            }
        }
        let mut interrupted = false;
        for m in messages {
            tokio::select! {
                r = sink.send(m) => if r.is_err() { return; },
                _ = closing.changed() => { interrupted = true; break; }
            }
        }
        if interrupted || fatal.is_some() || *closing.borrow() {
            // An overflow of the reliable queue leaves its error here.
            if fatal.is_none() {
                fatal = conn.take_fatal();
            }
            let close = match &fatal {
                Some(err) => CloseFrame {
                    code: err.code.close_code().unwrap_or(1011),
                    reason: Utf8Bytes::from_static(""),
                },
                None => CloseFrame {
                    code: 1001,
                    reason: Utf8Bytes::from_static("going away"),
                },
            };
            let error = fatal.as_ref().map(|e| wrap(&error_text(e)));
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                if let Some(m) = error {
                    sink.send(m).await?;
                }
                sink.send(Message::Close(Some(close))).await
            })
            .await;
            conn.closing.send_replace(true);
            return;
        }
        tokio::select! {
            () = conn.notify.notified() => {}
            r = closing.changed() => { if r.is_err() { return; } }
        }
    }
}

struct Reader {
    state: Arc<ServerState>,
    conn: Arc<Conn>,
    hello: Option<(ConnectionRole, ClientHello)>,
    last_frame_id: Option<u64>,
    errors: VecDeque<Instant>,
    hand_times: VecDeque<Instant>,
}

/// How a connection ended, as the reader saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// A fatal error is queued for the writer.
    Fatal,
    /// The client closed, the transport failed, or the server is closing.
    Closed,
}

/// What to do after a message.
enum Flow {
    Continue,
    /// A fatal error was queued.
    Stop,
    /// A `start_session` that needs the agent's ticket check first.
    Authorize(QueuedCommand),
}

impl Reader {
    async fn run(&mut self, mut stream: SplitStream<WebSocket>) -> End {
        let mut closing = self.conn.closing.subscribe();
        let mut shutdown = self.state.shutdown.clone();
        if *shutdown.borrow() {
            return End::Closed;
        }
        let hello_deadline = tokio::time::Instant::now() + HELLO_TIMEOUT;
        loop {
            let next = tokio::select! {
                m = stream.next() => m,
                () = tokio::time::sleep_until(hello_deadline), if self.hello.is_none() => {
                    self.fatal(WsErrorCode::HelloTimeout, "no hello within 5 s", None);
                    return End::Fatal;
                }
                _ = closing.changed() => return End::Closed,
                _ = shutdown.changed() => return End::Closed,
            };
            let flow = match next {
                None | Some(Err(_)) => return End::Closed,
                Some(Ok(Message::Text(text))) => self.on_text(text.as_bytes()),
                Some(Ok(Message::Binary(_))) if self.hello.is_none() => {
                    self.fatal(
                        WsErrorCode::HelloRequired,
                        "the first message must be hello (binary frame received)",
                        None,
                    );
                    Flow::Stop
                }
                Some(Ok(Message::Binary(_))) => self.error(
                    WsErrorCode::InvalidMessage,
                    "binary frames are not accepted from clients",
                    None,
                ),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => Flow::Continue,
                Some(Ok(Message::Close(_))) => return End::Closed,
            };
            match flow {
                Flow::Continue => {}
                Flow::Stop => return End::Fatal,
                Flow::Authorize(command) => self.authorize(command).await,
            }
        }
    }

    /// Hands a `start_session` to the agent bridge, which checks the ticket, sets the permit
    /// and queues the command; waits for it so the order of this connection's commands holds.
    async fn authorize(&self, command: QueuedCommand) {
        let Some(authorizer) = &self.state.authorizer else {
            return;
        };
        let operator = self
            .state
            .operator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let (done, wait) = oneshot::channel();
        let request = AuthRequest {
            operator,
            command,
            done,
        };
        match authorizer.send(request).await {
            Ok(()) => {
                let _ = tokio::time::timeout(AUTHORIZE_TIMEOUT, wait).await;
            }
            Err(mpsc::error::SendError(request)) => {
                // The agent bridge is gone: queue the command anyway so that the engine
                // answers it (with the permit it holds) and the client gets its
                // `command_result` instead of silence.
                warn!(
                    conn = self.conn.id,
                    "ticket check unavailable; start_session queued as is"
                );
                if self.state.commands.try_send(request.command).is_err() {
                    self.fatal(
                        WsErrorCode::Internal,
                        "the loop is not taking commands",
                        None,
                    );
                }
            }
        }
    }

    fn fatal(&self, code: WsErrorCode, message: &str, ref_seq: Option<u64>) {
        debug!(conn = self.conn.id, code = %code, "fatal protocol error");
        self.conn.set_fatal(WsError::new(code, message, ref_seq));
    }

    /// Sends a non-fatal error; too many of them in the window end the connection.
    fn error(&mut self, code: WsErrorCode, message: &str, ref_seq: Option<u64>) -> Flow {
        let now = Instant::now();
        while self
            .errors
            .front()
            .is_some_and(|t| now.duration_since(*t) > ERROR_WINDOW)
        {
            self.errors.pop_front();
        }
        self.errors.push_back(now);
        if self.errors.len() > MAX_ERRORS_IN_WINDOW {
            self.fatal(
                WsErrorCode::RateLimited,
                "too many invalid messages",
                ref_seq,
            );
            return Flow::Stop;
        }
        let err = WsError::new(code, message, ref_seq);
        self.reply(error_text(&err))
    }

    fn reply(&self, text: TextOut) -> Flow {
        if self.conn.push_reliable(Outgoing::Text(text)) {
            Flow::Continue
        } else {
            Flow::Stop
        }
    }

    fn on_text(&mut self, bytes: &[u8]) -> Flow {
        let message = match decode_client_frame(bytes) {
            Ok(m) => m,
            Err(e) => {
                if e.code.is_fatal() {
                    self.fatal(e.code, &e.message, e.ref_seq);
                    return Flow::Stop;
                }
                if self.hello.is_none() {
                    // Before `hello` the server sends nothing but its own `hello` (seq 0) or a
                    // fatal error (ws-protocol §4): a frame that is not a valid `hello` is
                    // `hello_required`, whatever its defect.
                    let message = format!("the first message must be a valid hello: {}", e.message);
                    self.fatal(WsErrorCode::HelloRequired, &message, e.ref_seq);
                    return Flow::Stop;
                }
                return self.error(e.code, &e.message, e.ref_seq);
            }
        };
        let seq = message.seq;
        if self.hello.is_none() {
            return match message.body {
                ClientBody::Hello(hello) => self.on_hello(seq, hello),
                _ => {
                    self.fatal(
                        WsErrorCode::HelloRequired,
                        "the first message must be hello",
                        Some(seq),
                    );
                    Flow::Stop
                }
            };
        }
        let controller = matches!(self.hello, Some((ConnectionRole::Controller, _)));
        match message.body {
            ClientBody::Hello(_) => self.error(
                WsErrorCode::DuplicateHello,
                "hello already received",
                Some(seq),
            ),
            ClientBody::Ping => {
                let data = format!(r#"{{"ping_seq":{},"ping_t_ns":{}}}"#, seq, message.t_ns);
                self.reply(TextOut {
                    type_name: "pong",
                    data: data.into(),
                })
            }
            ClientBody::HandFrame(_) | ClientBody::PeripheralState(_) | ClientBody::Command(_)
                if !controller =>
            {
                self.error(
                    WsErrorCode::NotPermitted,
                    "only the controller connection may send this message",
                    Some(seq),
                )
            }
            ClientBody::HandFrame(_) => self.on_hand_frame(message),
            ClientBody::PeripheralState(levels) => {
                if !self.state.inputs().peripheral_state_accepted {
                    return self.error(
                        WsErrorCode::InputNotAccepted,
                        "peripheral_state is not accepted by this runtime",
                        Some(seq),
                    );
                }
                match &self.state.peripheral {
                    PeripheralSink::Mailbox(m) => {
                        m.update(levels, (false, false), self.state.clock.now().0);
                    }
                    PeripheralSink::SimNode(s) => s.set(levels),
                    PeripheralSink::None => {}
                }
                Flow::Continue
            }
            ClientBody::Command(command) => {
                if let RuntimeCommand::SetOperator { user_id } = &command {
                    *self
                        .state
                        .operator
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(user_id.clone());
                }
                let start = matches!(command, RuntimeCommand::StartSession {});
                let queued = (
                    CommandInput {
                        origin: CommandOrigin::Ws,
                        ref_seq: Some(seq),
                        command,
                    },
                    Some(self.conn.id),
                );
                if start && self.state.authorizer.is_some() {
                    return Flow::Authorize(queued);
                }
                match self.state.commands.try_send(queued) {
                    Ok(()) => Flow::Continue,
                    Err(TrySendError::Full(_)) => {
                        self.fatal(WsErrorCode::RateLimited, "command queue full", Some(seq));
                        Flow::Stop
                    }
                    Err(TrySendError::Disconnected(_)) => {
                        self.fatal(WsErrorCode::Internal, "the loop is not running", Some(seq));
                        Flow::Stop
                    }
                }
            }
        }
    }

    fn on_hello(&mut self, seq: u64, hello: ClientHello) -> Flow {
        if !hello.supports_current_version() {
            self.fatal(
                WsErrorCode::UnsupportedVersion,
                "protocol version 1 is not offered",
                Some(seq),
            );
            return Flow::Stop;
        }
        let role = if hello.role == ConnectionRole::Controller {
            let mut c = self
                .state
                .controller
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if c.is_none() {
                *c = Some(self.conn.id);
                ConnectionRole::Controller
            } else {
                ConnectionRole::Observer
            }
        } else {
            ConnectionRole::Observer
        };
        let sim = self
            .state
            .hello
            .case
            .as_ref()
            .is_some_and(|c| c.has_sim_region);
        let binary = BinaryChannels {
            particle_positions: hello.binary.particle_positions && sim,
            surface_topology: hello.binary.surface_topology && sim,
        };
        let mut data = self.state.hello.clone();
        data.granted_role = role;
        data.binary = binary;
        let text = match serde_json::to_string(&data) {
            Ok(t) => t,
            Err(e) => {
                self.fatal(WsErrorCode::Internal, &e.to_string(), Some(seq));
                return Flow::Stop;
            }
        };
        info!(conn = self.conn.id, role = %role, "client said hello");
        self.hello = Some((role, hello));
        self.state.hub.activate(&self.conn, text, binary);
        Flow::Continue
    }

    fn on_hand_frame(&mut self, message: ClientMessage) -> Flow {
        let seq = message.seq;
        let ClientBody::HandFrame(mut frame) = message.body else {
            return Flow::Continue;
        };
        if !self.state.inputs().hand_frames_accepted {
            return self.error(
                WsErrorCode::InputNotAccepted,
                "hand_frame is not accepted by this runtime",
                Some(seq),
            );
        }
        let now = Instant::now();
        while self
            .hand_times
            .front()
            .is_some_and(|t| now.duration_since(*t) > HAND_RATE_WINDOW)
        {
            self.hand_times.pop_front();
        }
        self.hand_times.push_back(now);
        let window_s = usize::try_from(HAND_RATE_WINDOW.as_secs()).unwrap_or(2);
        if self.hand_times.len() > MAX_HAND_FRAMES_PER_S * window_s {
            self.fatal(
                WsErrorCode::RateLimited,
                "more than 240 hand_frame per second",
                Some(seq),
            );
            return Flow::Stop;
        }
        if self
            .last_frame_id
            .is_some_and(|last| frame.frame_id <= last)
        {
            self.state.stale_hand_frames.fetch_add(1, Ordering::Relaxed);
            return Flow::Continue;
        }
        self.last_frame_id = Some(frame.frame_id);
        // Section 3: keep the age the client declares, measured on the runtime clock.
        let t_rx = self.state.clock.now().0;
        let age = message.t_ns.saturating_sub(frame.t_capture_ns);
        frame.t_capture_ns = t_rx.saturating_sub(age);
        self.state.hands.push(IngressFrame {
            frame,
            t_ingress_ns: t_rx,
        });
        Flow::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_names_follow_the_protocol_pattern() {
        assert!(valid_blob_name("sim_nodes"));
        assert!(valid_blob_name("a"));
        assert!(valid_blob_name("endo.positions-1"));
        for bad in [
            "",
            "..",
            "../manifest",
            "A",
            "_x",
            "a/b",
            "a\\b",
            "%2e%2e",
            &"a".repeat(65),
        ] {
            assert!(!valid_blob_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn envelope_matches_the_core_serialisation() {
        let text = envelope("pong", 3, 7, r#"{"ping_seq":1,"ping_t_ns":2}"#);
        let parsed = starkpel_core::ws::decode_server_frame(text.as_bytes()).unwrap();
        let starkpel_core::ws::ServerFrame::Message(m) = parsed else {
            panic!("not a message");
        };
        assert_eq!(serde_json::to_string(&m).unwrap(), text);
    }
}
