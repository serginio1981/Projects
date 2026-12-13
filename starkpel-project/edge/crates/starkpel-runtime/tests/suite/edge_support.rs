//! Helpers of the part B tests: a running `Edge` on an ephemeral port with the signed test
//! bundle, a WebSocket client that validates every text message against the
//! `ws-server-message` schema, a minimal HTTP client, and the scenario script translated to
//! WebSocket messages.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use starkpel_core::input_script::InputScript;
use starkpel_core::ws::binary::{decode, BinaryFrame, Decoded};
use starkpel_runtime::edge::app::Edge;
use starkpel_runtime::edge::config::{EdgeConfig, PeripheralAdapter};
use starkpel_runtime::{ScriptInput, TickSource};
use starkpel_scene::test_support::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::common::{permit, schema_errors, slab_case, validator, TestCase};

/// Writes `<dir>/test.pub.json` for the signer of [`slab_case`].
pub fn write_pubkey(dir: &Path, key: &[u8; 32]) -> PathBuf {
    let path = dir.join("test.pub.json");
    let doc = json!({
        "key_id": "test-key",
        "algorithm": "ed25519",
        "public_key_hex": hex::encode(key),
        "usage": ["bundle"]
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    path
}

/// A bundle, its key file and a work directory.
pub struct Fixture {
    pub tc: TestCase,
    pub work: TempDir,
    pub pubkey: PathBuf,
}

impl Fixture {
    pub fn new(tag: &str) -> Fixture {
        let tc = slab_case(tag);
        let work = TempDir::new(&format!("{tag}-work"));
        let pubkey = write_pubkey(work.path(), &tc.public_key);
        Fixture { tc, work, pubkey }
    }

    pub fn bundle(&self) -> &Path {
        self.tc.dir.path()
    }

    /// Configuration on an ephemeral port, development permit, peripheral over WebSocket.
    pub fn config(&self) -> EdgeConfig {
        let mut c = EdgeConfig::default();
        c.server.bind = "127.0.0.1:0".parse().unwrap();
        c.case.bundle_dir = Some(self.bundle().to_path_buf());
        c.case.pubkey = Some(self.pubkey.clone());
        c.runtime.paths.sessions_dir = self.work.path().join("sessions");
        c.runtime.session.ticket_required = false;
        c.runtime.session.dev_authorized_users = permit().authorized_users;
        c.io.peripheral = PeripheralAdapter::Websocket;
        c
    }
}

pub async fn start_edge(config: EdgeConfig) -> Edge {
    Edge::start(config).await.expect("edge starts")
}

// ------------------------------------------------------------------------------- client

/// One message from the server.
#[derive(Debug, Clone)]
pub enum Msg {
    Text(Value),
    Binary(BinaryFrame),
    Close(Option<u16>),
}

impl Msg {
    pub fn is_type(&self, ty: &str) -> bool {
        matches!(self, Msg::Text(v) if v["type"] == ty)
    }
}

pub struct Client {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    seq: u64,
    validator: Arc<jsonschema::Validator>,
    pub texts_validated: usize,
    pub binaries: usize,
    pub closed: Option<Option<u16>>,
}

pub fn server_validator() -> Arc<jsonschema::Validator> {
    Arc::new(validator("ws-server-message"))
}

impl Client {
    pub async fn connect(addr: SocketAddr, validator: Arc<jsonschema::Validator>) -> Client {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/v1"))
            .await
            .expect("websocket connects");
        Client::from_stream(ws, validator)
    }

    pub fn from_stream(
        ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
        validator: Arc<jsonschema::Validator>,
    ) -> Client {
        Client {
            ws,
            seq: 0,
            validator,
            texts_validated: 0,
            binaries: 0,
            closed: None,
        }
    }

    pub async fn send_raw(&mut self, text: String) {
        self.ws.send(Message::text(text)).await.expect("send");
    }

    pub async fn send_binary(&mut self, bytes: Vec<u8>) {
        self.ws.send(Message::binary(bytes)).await.expect("send");
    }

    /// Sends a client message (next `seq`, `t_ns` given) and returns its `seq`.
    pub async fn send(&mut self, ty: &str, t_ns: u64, data: Value) -> u64 {
        let seq = self.seq;
        self.seq += 1;
        let doc = json!({"type": ty, "seq": seq, "t_ns": t_ns, "data": data});
        self.send_raw(doc.to_string()).await;
        seq
    }

    /// `hello` with both binary channels; returns the server's `hello` data.
    pub async fn hello(&mut self, role: &str) -> Value {
        self.send(
            "hello",
            1,
            json!({
                "protocol": "starkpel-ws",
                "protocol_versions": [1],
                "client": {"name": "edge-test", "version": "0.1.0"},
                "role": role,
                "binary": {"particle_positions": true, "surface_topology": true}
            }),
        )
        .await;
        let msg = self
            .wait_for(5, |m| m.is_type("hello"))
            .await
            .expect("server hello");
        let Msg::Text(v) = msg else { unreachable!() };
        // ws-protocol §4: the server's hello is its first message, seq 0.
        assert_eq!(v["seq"], 0, "server hello is not seq 0: {v}");
        v["data"].clone()
    }

    /// The next message (every text message is validated against `ws-server-message`).
    pub async fn next(&mut self, within: Duration) -> Option<Msg> {
        let item = tokio::time::timeout(within, self.ws.next()).await.ok()?;
        let msg = match item {
            None | Some(Err(_)) => {
                self.closed.get_or_insert(None);
                Msg::Close(None)
            }
            Some(Ok(Message::Text(t))) => {
                let v: Value = serde_json::from_str(t.as_str()).expect("server text is JSON");
                let errors = schema_errors(&self.validator, &v);
                assert!(errors.is_empty(), "invalid server message: {errors:?}\n{v}");
                self.texts_validated += 1;
                Msg::Text(v)
            }
            Some(Ok(Message::Binary(b))) => {
                self.binaries += 1;
                match decode(&b, None).expect("binary frame decodes") {
                    Decoded::Frame(f) => Msg::Binary(f),
                    Decoded::Ignored { .. } => panic!("unknown binary message type"),
                }
            }
            Some(Ok(Message::Close(frame))) => {
                let code = frame.map(|f| u16::from(f.code));
                self.closed = Some(code);
                Msg::Close(code)
            }
            Some(Ok(_)) => return Box::pin(self.next(within)).await,
        };
        Some(msg)
    }

    /// Reads until `pred` holds (or the connection closes, or `secs` pass).
    pub async fn wait_for(&mut self, secs: u64, mut pred: impl FnMut(&Msg) -> bool) -> Option<Msg> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return None;
            }
            let msg = self.next(left).await?;
            if pred(&msg) {
                return Some(msg);
            }
            if let Msg::Close(_) = msg {
                return None;
            }
        }
    }

    /// Reads everything available for `dur`.
    pub async fn drain(&mut self, dur: Duration) -> Vec<Msg> {
        let deadline = tokio::time::Instant::now() + dur;
        let mut out = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return out;
            }
            match self.next(left).await {
                Some(Msg::Close(c)) => {
                    out.push(Msg::Close(c));
                    return out;
                }
                Some(m) => out.push(m),
                None => return out,
            }
        }
    }

    /// Waits for an `error` with `code`; returns its data.
    pub async fn expect_error(&mut self, code: &str) -> Value {
        let m = self
            .wait_for(5, |m| matches!(m, Msg::Text(v) if v["type"] == "error"))
            .await
            .unwrap_or_else(|| panic!("no error {code}"));
        let Msg::Text(v) = m else { unreachable!() };
        assert_eq!(v["data"]["code"], code, "{v}");
        v["data"].clone()
    }

    /// Waits for the close frame; returns its code.
    pub async fn expect_close(&mut self) -> Option<u16> {
        if let Some(c) = self.closed {
            return c;
        }
        let m = self.wait_for(5, |m| matches!(m, Msg::Close(_))).await;
        match m {
            Some(Msg::Close(c)) => c,
            _ => self
                .closed
                .unwrap_or_else(|| panic!("connection not closed")),
        }
    }

    pub async fn close(mut self) {
        let _ = self
            .ws
            .close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: CloseCode::Normal,
                reason: "".into(),
            }))
            .await;
    }
}

// --------------------------------------------------------------------------------- http

/// `GET path` over a fresh connection; returns status and body.
pub async fn http_get(addr: SocketAddr, path: &str) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let request = format!("GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut raw))
        .await
        .expect("response in time")
        .expect("read");
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("header end");
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("status");
    let mut body = raw[split + 4..].to_vec();
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        body = dechunk(&body);
    }
    (status, body)
}

fn dechunk(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(eol) = data.windows(2).position(|w| w == b"\r\n") else {
            return out;
        };
        let size =
            usize::from_str_radix(std::str::from_utf8(&data[..eol]).unwrap().trim(), 16).unwrap();
        if size == 0 {
            return out;
        }
        out.extend_from_slice(&data[eol + 2..eol + 2 + size]);
        data = &data[eol + 2 + size + 2..];
    }
}

// ------------------------------------------------------------------- scripted controller

/// One tick's worth of client messages from a script: `(ty, t_ns, data)`.
pub type Outgoing = Vec<(&'static str, u64, Value)>;

/// Translates a script into WebSocket messages, one batch per tick of 120 Hz: hand frames as
/// `hand_frame`, peripheral levels as `peripheral_state` (repeated every 5 ticks so the
/// mailbox never goes stale), commands as `command`.
pub fn script_batches(script: &InputScript, tc: &TestCase, ticks: u64) -> Vec<Outgoing> {
    let mut input = ScriptInput::new(
        script,
        120,
        1_000_000_000,
        &tc.case.case_ref(),
        &permit().authorized_users,
    )
    .expect("script compiles");
    let mut levels: Option<Value> = None;
    let mut out = Vec::new();
    for tick in 0..ticks {
        let now = 1_000_000_000 + tick * 8_333_333;
        let inputs = input.poll(tick, now);
        let mut batch: Outgoing = Vec::new();
        if let Some(p) = inputs.peripheral {
            levels = Some(serde_json::to_value(p).unwrap());
        }
        if let Some(l) = &levels {
            if inputs.peripheral.is_some() || tick % 5 == 0 {
                batch.push(("peripheral_state", now, l.clone()));
            }
        }
        for c in &inputs.commands {
            batch.push(("command", now, serde_json::to_value(&c.command).unwrap()));
        }
        for f in &inputs.hand_frames {
            batch.push((
                "hand_frame",
                f.frame.t_capture_ns,
                serde_json::to_value(&f.frame).unwrap(),
            ));
        }
        out.push(batch);
    }
    out
}

/// Sends released, connected peripheral levels every 20 ms until a `scene_state` shows the
/// peripheral connected (with the simulated node, the link is re-established after the first
/// `peripheral_state`; before it the peripheral is lost, `ws-protocol` §7.3).
pub async fn link_peripheral(client: &mut Client) {
    let levels = json!({"connected": true, "clutch_pressed": false, "stop_asserted": false, "aux_pressed": false});
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        client.send("peripheral_state", 1, levels.clone()).await;
        for m in client.drain(Duration::from_millis(20)).await {
            if let Msg::Text(v) = &m {
                if v["type"] == "scene_state" && v["data"]["peripheral"]["connected"] == true {
                    return;
                }
            }
        }
    }
    panic!("the peripheral never read connected");
}

/// Sends the batches at 120 Hz while a reader task keeps the replies; returns them.
pub async fn play(client: &mut Client, batches: &[Outgoing]) -> Vec<Msg> {
    let mut seen = Vec::new();
    let start = tokio::time::Instant::now();
    for (i, batch) in batches.iter().enumerate() {
        for (ty, t, data) in batch {
            client.send(ty, *t, data.clone()).await;
        }
        let due = start + Duration::from_nanos(8_333_333 * (i as u64 + 1));
        // Read what arrived meanwhile (keeps this client fast).
        loop {
            let left = due.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                break;
            }
            match client.next(left).await {
                Some(Msg::Close(c)) => panic!("closed during the script: {c:?}"),
                Some(m) => seen.push(m),
                None => break,
            }
        }
    }
    seen
}

/// `data` of every `scene_state` among `msgs`.
pub fn scene_states(msgs: &[Msg]) -> Vec<Value> {
    msgs.iter()
        .filter_map(|m| match m {
            Msg::Text(v) if v["type"] == "scene_state" => Some(v["data"].clone()),
            _ => None,
        })
        .collect()
}
