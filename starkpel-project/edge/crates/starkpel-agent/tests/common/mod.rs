//! Test harness shared by the integration tests: embedded `rumqttd` broker, a TCP proxy that
//! simulates network cuts, a "cloud" observer client, a minimal HTTP/1.1 server, JSON Schema
//! validation against the contracts, and agent construction with simulated integrations.
//!
//! Everything binds to 127.0.0.1 with ephemeral ports; nothing touches the Internet.

#![allow(dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
use serde_json::{json, Value};
use starkpel_agent::agent::{self, AgentHandle, Integrations};
use starkpel_agent::backoff::BackoffConfig;
use starkpel_agent::clock::ClockConfig;
use starkpel_agent::config::{AgentConfig, MqttConfig, TrustStore, TrustedKey};
use starkpel_agent::ota::SimInstaller;
use starkpel_agent::traits::{DirSessionSource, SimRuntime};
use starkpel_core::crypto::{KeyUsage, SignedEnvelope};
use starkpel_core::ids::{DeviceId, Semver, TargetTriple, TenantId};
use starkpel_core::time::{ManualWallClock, Timestamp};
use starkpel_scene::test_support::TestSigner;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

pub const TENANT: &str = "acme";
pub const DEVICE: &str = "table-01";
pub const NOW: &str = "2026-03-02T10:00:00Z";
pub const PREFIX: &str = "starkpel/v1/acme/devices/table-01";

pub fn contracts_dir() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../contracts"))
}

// ------------------------------------------------------------------------------ schemas

/// Validator for one contract schema (all schemas registered as resources).
pub fn validator(name: &str) -> jsonschema::Validator {
    let dir = contracts_dir().join("jsonschema");
    let mut schemas = HashMap::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let file = path.file_name().unwrap().to_str().unwrap().to_owned();
        if let Some(stem) = file.strip_suffix(".schema.json") {
            let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            schemas.insert(stem.to_owned(), value);
        }
    }
    let root = schemas.get(name).unwrap().clone();
    let mut options = jsonschema::options();
    for (key, schema) in &schemas {
        let resource = jsonschema::Resource::from_contents(schema.clone()).unwrap();
        options.with_resource(format!("urn:starkpel:contracts:v1:{key}"), resource);
    }
    options.build(&root).unwrap()
}

pub fn schema_errors(validator: &jsonschema::Validator, doc: &Value) -> Vec<String> {
    validator
        .iter_errors(doc)
        .map(|e| format!("{e} at `{}`", e.instance_path))
        .collect()
}

// ------------------------------------------------------------------------------- broker

/// A free port: bind port 0, read it, release it. rumqttd binds the configured address
/// itself, so another socket may take the port in between; [`start_broker`] detects that.
pub fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// Starts an embedded rumqttd (MQTT 3.1.1) on 127.0.0.1 and returns its port.
///
/// The port comes from [`free_port`], so the listener found there could belong to someone
/// else (another test's proxy or broker took the port first). Each attempt therefore checks
/// that a message published over TCP reaches this broker's own local link, and retries on a
/// fresh port otherwise.
pub async fn start_broker() -> u16 {
    for _ in 0..5 {
        if let Some(port) = try_start_broker().await {
            return port;
        }
    }
    panic!("no embedded broker could be started");
}

async fn try_start_broker() -> Option<u16> {
    use rumqttd::{Config, ConnectionSettings, Notification, RouterConfig, ServerSettings};
    let port = free_port();
    let mut v4 = HashMap::new();
    v4.insert(
        "v4".to_owned(),
        ServerSettings {
            name: "v4".to_owned(),
            listen: SocketAddr::from(([127, 0, 0, 1], port)),
            tls: None,
            next_connection_delay_ms: 1,
            connections: ConnectionSettings {
                connection_timeout_ms: 60_000,
                max_payload_size: 1024 * 1024,
                max_inflight_count: 200,
                auth: None,
                external_auth: None,
                dynamic_filters: true,
            },
        },
    );
    let config = Config {
        id: 0,
        router: RouterConfig {
            max_connections: 100,
            max_outgoing_packet_count: 200,
            max_segment_size: 10 * 1024 * 1024,
            max_segment_count: 10,
            ..RouterConfig::default()
        },
        v4: Some(v4),
        ..Config::default()
    };
    let mut broker = rumqttd::Broker::new(config);
    let probe_topic = format!("harness/probe/{}/{port}", std::process::id());
    let (mut probe_tx, mut probe_rx) = broker.link("harness-probe").ok()?;
    probe_tx.subscribe(probe_topic.clone()).ok()?;
    std::thread::spawn(move || {
        let _ = broker.start();
    });
    let mut listening = false;
    for _ in 0..200 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            listening = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if !listening {
        return None;
    }

    // Publish the probe over TCP and wait for it on this broker's local link.
    let (client, mut eventloop) = AsyncClient::new(
        MqttOptions::new(format!("harness-probe-{port}"), "127.0.0.1", port),
        10,
    );
    client
        .publish(
            probe_topic.clone(),
            QoS::AtLeastOnce,
            false,
            b"probe".to_vec(),
        )
        .await
        .ok()?;
    let pump = tokio::spawn(async move {
        loop {
            if eventloop.poll().await.is_err() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    });
    let (reached, probe_rx) = tokio::task::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            match probe_rx.recv_deadline(deadline) {
                Ok(Some(Notification::Forward(forward)))
                    if forward.publish.topic.as_ref() == probe_topic.as_bytes() =>
                {
                    return (true, probe_rx);
                }
                Ok(_) if std::time::Instant::now() < deadline => {}
                _ => return (false, probe_rx),
            }
        }
    })
    .await
    .ok()?;
    let _ = client.try_disconnect();
    pump.abort();
    // The local link lives as long as the broker; dropping it would make the router log a
    // disconnected link for nothing.
    std::mem::forget((probe_tx, probe_rx));
    reached.then_some(port)
}

// -------------------------------------------------------------------------------- proxy

/// TCP proxy (true ephemeral port) in front of the broker. `cut` closes every connection
/// abruptly and refuses new ones until `restore`. `blackhole` keeps the connections open but
/// silently discards everything in both directions (a link that died without a FIN): the
/// agent's writes succeed and no PUBACK ever comes back.
pub struct Proxy {
    pub port: u16,
    up: Arc<AtomicBool>,
    hole: Arc<AtomicBool>,
    conns: Arc<Mutex<Vec<JoinHandle<()>>>>,
    accept: JoinHandle<()>,
}

impl Proxy {
    pub async fn start(target: u16) -> Proxy {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let up = Arc::new(AtomicBool::new(true));
        let hole = Arc::new(AtomicBool::new(false));
        let conns: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::default();
        let (up2, conns2, hole2) = (Arc::clone(&up), Arc::clone(&conns), Arc::clone(&hole));
        let accept = tokio::spawn(async move {
            loop {
                let Ok((inbound, _)) = listener.accept().await else {
                    return;
                };
                if !up2.load(Ordering::SeqCst) {
                    drop(inbound);
                    continue;
                }
                let hole = Arc::clone(&hole2);
                let task = tokio::spawn(async move {
                    if let Ok(outbound) = TcpStream::connect(("127.0.0.1", target)).await {
                        let (in_read, in_write) = inbound.into_split();
                        let (out_read, out_write) = outbound.into_split();
                        tokio::select! {
                            () = pipe(in_read, out_write, Arc::clone(&hole)) => {}
                            () = pipe(out_read, in_write, hole) => {}
                        }
                    }
                });
                conns2.lock().unwrap().push(task);
            }
        });
        Proxy {
            port,
            up,
            hole,
            conns,
            accept,
        }
    }

    pub fn cut(&self) {
        self.up.store(false, Ordering::SeqCst);
        for task in self.conns.lock().unwrap().drain(..) {
            task.abort();
        }
    }

    pub fn restore(&self) {
        self.hole.store(false, Ordering::SeqCst);
        self.up.store(true, Ordering::SeqCst);
    }

    /// Starts discarding the traffic of the open connections (see the type).
    pub fn blackhole(&self) {
        self.hole.store(true, Ordering::SeqCst);
    }
}

/// Copies `from` to `to` until either side closes; while `hole` is set, reads and discards.
async fn pipe(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    hole: Arc<AtomicBool>,
) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = match from.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if hole.load(Ordering::SeqCst) {
            continue;
        }
        if to.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.accept.abort();
        self.cut();
    }
}

// ----------------------------------------------------------------------------- observer

#[derive(Debug, Clone)]
pub struct Seen {
    pub topic: String,
    pub payload: Vec<u8>,
    pub retain: bool,
}

impl Seen {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.payload).unwrap_or(Value::Null)
    }
}

/// The "cloud": a client connected directly to the broker that records everything under the
/// device prefix and can publish desired states and commands.
pub struct Observer {
    pub client: AsyncClient,
    pub seen: Arc<Mutex<Vec<Seen>>>,
    task: JoinHandle<()>,
    seq: std::sync::atomic::AtomicU64,
}

impl Observer {
    pub async fn connect(port: u16, id: &str) -> Observer {
        let mut options = MqttOptions::new(id, "127.0.0.1", port);
        options.set_keep_alive(Duration::from_secs(30));
        options.set_max_packet_size(1024 * 1024, 1024 * 1024);
        let (client, mut eventloop) = AsyncClient::new(options, 100);
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let seen2 = Arc::clone(&seen);
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let mut ready_tx = Some(ready_tx);
        let subscriber = client.clone();
        let task = tokio::spawn(async move {
            loop {
                match eventloop.poll().await {
                    Ok(Event::Incoming(Packet::Publish(p))) => seen2.lock().unwrap().push(Seen {
                        topic: p.topic.clone(),
                        payload: p.payload.to_vec(),
                        retain: p.retain,
                    }),
                    // (Re)subscribe on every connection: a SUBSCRIBE in flight when a
                    // connection drops is not replayed by rumqttc.
                    Ok(Event::Incoming(Packet::ConnAck(_))) => {
                        let _ = subscriber.try_subscribe(format!("{PREFIX}/#"), QoS::AtLeastOnce);
                    }
                    Ok(Event::Incoming(Packet::SubAck(_))) => {
                        if let Some(tx) = ready_tx.take() {
                            let _ = tx.send(());
                        }
                    }
                    Ok(_) => {}
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        });
        tokio::time::timeout(Duration::from_secs(10), ready_rx)
            .await
            .unwrap_or_else(|_| panic!("observer {id} not subscribed on port {port}"))
            .unwrap();
        Observer {
            client,
            seen,
            task,
            seq: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub fn on(&self, suffix: &str) -> Vec<Seen> {
        let topic = format!("{PREFIX}/{suffix}");
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.topic == topic)
            .cloned()
            .collect()
    }

    pub fn starting_with(&self, suffix: &str) -> Vec<Seen> {
        let topic = format!("{PREFIX}/{suffix}");
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.topic.starts_with(&topic))
            .cloned()
            .collect()
    }

    pub fn clear(&self) {
        self.seen.lock().unwrap().clear();
    }

    /// Waits until `check` returns Some.
    pub async fn wait_for<T>(&self, secs: u64, mut check: impl FnMut(&Observer) -> Option<T>) -> T {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
        loop {
            if let Some(v) = check(self) {
                return v;
            }
            if tokio::time::Instant::now() > deadline {
                let topics: Vec<String> = self
                    .seen
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|s| format!("{} {}", s.topic, String::from_utf8_lossy(&s.payload)))
                    .collect();
                panic!("timed out; seen:\n{}", topics.join("\n"));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Cloud-to-device envelope.
    pub fn envelope(&self, schema: &str, data: Value) -> Vec<u8> {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        serde_json::to_vec(&json!({
            "schema": schema,
            "tenant_id": TENANT,
            "device_id": DEVICE,
            "boot_id": "3c1f0b9a-6d2e-4f7a-9b8c-5d4e3f2a1b0c",
            "seq": seq,
            "ts": NOW,
            "data": data
        }))
        .unwrap()
    }

    pub async fn publish_desired(&self, data: Value) {
        let payload = self.envelope("shadow-desired/1", data);
        self.client
            .publish(
                format!("{PREFIX}/state/desired"),
                QoS::AtLeastOnce,
                true,
                payload,
            )
            .await
            .unwrap();
    }

    pub async fn publish_raw(&self, topic: &str, retain: bool, payload: Vec<u8>) {
        self.client
            .publish(topic, QoS::AtLeastOnce, retain, payload)
            .await
            .unwrap();
    }

    pub async fn command(&self, cmd_id: &str, name: &str, params: Value) {
        self.command_at(
            cmd_id,
            name,
            params,
            "2026-03-02T09:59:00Z",
            "2026-03-02T11:00:00Z",
        )
        .await;
    }

    pub async fn command_at(
        &self,
        cmd_id: &str,
        name: &str,
        params: Value,
        issued_at: &str,
        expires_at: &str,
    ) {
        let data = json!({
            "cmd_id": cmd_id,
            "name": name,
            "params": params,
            "issued_at": issued_at,
            "expires_at": expires_at
        });
        let payload = self.envelope("command-request/1", data);
        self.client
            .publish(
                format!("{PREFIX}/cmd/req/{cmd_id}"),
                QoS::AtLeastOnce,
                false,
                payload,
            )
            .await
            .unwrap();
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub fn desired_data(version: u64, period: u16) -> Value {
    json!({
        "version": version,
        "sim": {"quality": "high"},
        "telemetry": {"period_s": period},
        "cases": [],
        "software": {"channel": "stable", "target_version": null},
        "tickets": [],
        "revoked_ticket_ids": [],
        "withdrawn_cases": []
    })
}

// --------------------------------------------------------------------------------- agent

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> TempDir {
        let n: u64 = rand::random();
        let path = std::env::temp_dir().join(format!(
            "starkpel-agent-it-{tag}-{}-{n:016x}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn trust_for(signer: &TestSigner) -> TrustStore {
    TrustStore {
        keys: vec![TrustedKey {
            key_id: signer.key_id().clone(),
            public_key_hex: hex::encode(signer.public_key()),
            usages: vec![KeyUsage::Ticket, KeyUsage::Bundle, KeyUsage::Ota],
        }],
    }
}

pub fn seal(signer: &TestSigner, doc: &Value) -> SignedEnvelope {
    let bytes = serde_json::to_vec(doc).unwrap();
    SignedEnvelope::from_parts(&bytes, &signer.sign(&bytes), signer.key_id().clone())
}

pub struct Rig {
    pub runtime: Arc<SimRuntime>,
    pub installer: Arc<SimInstaller>,
    pub clock: Arc<ManualWallClock>,
    pub sessions_dir: PathBuf,
}

pub fn config(port: u16, data: &Path, trust: TrustStore) -> AgentConfig {
    let mut mqtt = MqttConfig::plain("127.0.0.1", port);
    mqtt.backoff = BackoffConfig {
        initial: Duration::from_millis(100),
        max: Duration::from_millis(400),
        multiplier: 2.0,
        jitter: 0.5,
    };
    mqtt.backoff_seed = Some(7);
    let mut config = AgentConfig::new(
        TenantId::new(TENANT).unwrap(),
        DeviceId::new(DEVICE).unwrap(),
        data.to_path_buf(),
        Semver::parse("0.1.0").unwrap(),
        TargetTriple::new("x86_64-unknown-linux-gnu").unwrap(),
        mqtt,
    );
    config.trust = trust;
    config.clock = ClockConfig {
        rtc_backed: true,
        ..ClockConfig::default()
    };
    config.reported_min_interval = Duration::from_millis(100);
    config
}

pub fn rig(data: &Path) -> Rig {
    let sessions_dir = data.join("runtime-sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    Rig {
        runtime: Arc::new(SimRuntime::new(Semver::parse("0.1.0").unwrap())),
        installer: Arc::new(SimInstaller::new(Semver::parse("0.1.0").unwrap())),
        clock: Arc::new(ManualWallClock::new(&Timestamp::parse(NOW).unwrap())),
        sessions_dir,
    }
}

pub async fn start_agent(config: AgentConfig, rig: &Rig) -> AgentHandle {
    let integrations = Integrations {
        applier: rig.runtime.clone(),
        telemetry: rig.runtime.clone(),
        commands: rig.runtime.clone(),
        sessions: Arc::new(DirSessionSource::new(rig.sessions_dir.clone())),
        installer: rig.installer.clone(),
        wall_clock: rig.clock.clone(),
    };
    agent::start(config, integrations).await.unwrap()
}

pub async fn wait_until(secs: u64, mut check: impl FnMut() -> bool, what: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while !check() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

// ---------------------------------------------------------------------------- HTTP server

#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

type Handler = Box<dyn Fn(&Recorded) -> (u16, Vec<u8>) + Send + Sync>;

/// Holds the answer to every request for one path until [`Hold::release`], without blocking a
/// runtime thread (a blocked worker starves the other tasks of the test runtime).
#[derive(Clone)]
pub struct Hold {
    entered: Arc<AtomicBool>,
    gate: Arc<tokio::sync::Semaphore>,
}

impl Default for Hold {
    fn default() -> Self {
        Self {
            entered: Arc::new(AtomicBool::new(false)),
            gate: Arc::new(tokio::sync::Semaphore::new(0)),
        }
    }
}

impl Hold {
    /// Whether a request for the path has arrived.
    pub fn entered(&self) -> bool {
        self.entered.load(Ordering::SeqCst)
    }

    /// Lets the held requests (and all later ones) be answered.
    pub fn release(&self) {
        self.gate.add_permits(1);
    }
}

#[derive(Default)]
pub struct HttpState {
    pub files: HashMap<String, Vec<u8>>,
    /// One-shot: serve only this many bytes of the file, then close the connection.
    pub cut_after: HashMap<String, usize>,
    pub requests: Vec<Recorded>,
    pub handlers: HashMap<String, Handler>,
    /// Remaining PUT requests answered with 500.
    pub fail_puts: usize,
    /// Paths whose answers wait for a release.
    pub holds: HashMap<String, Hold>,
}

/// Minimal HTTP/1.1 server (one request per connection, `Connection: close`), with `Range:
/// bytes=N-` support, simulated cuts and recorded requests.
pub struct HttpServer {
    pub base: String,
    pub state: Arc<Mutex<HttpState>>,
    task: JoinHandle<()>,
}

impl HttpServer {
    pub async fn start() -> HttpServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state: Arc<Mutex<HttpState>> = Arc::default();
        let state2 = Arc::clone(&state);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let state = Arc::clone(&state2);
                tokio::spawn(async move {
                    let _ = serve(stream, state).await;
                });
            }
        });
        HttpServer {
            base: format!("http://127.0.0.1:{port}"),
            state,
            task,
        }
    }

    pub fn put_file(&self, path: &str, bytes: Vec<u8>) {
        self.state
            .lock()
            .unwrap()
            .files
            .insert(path.to_owned(), bytes);
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.state.lock().unwrap().requests.clone()
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(mut stream: TcpStream, state: Arc<Mutex<HttpState>>) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let method = first.next().unwrap_or("").to_owned();
    let path = first.next().unwrap_or("").to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = buf[head_end..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    let request = Recorded {
        method: method.clone(),
        path: path.clone(),
        headers: headers.clone(),
        body,
    };
    let hold = state.lock().unwrap().holds.get(&path).cloned();
    if let Some(hold) = hold {
        hold.entered.store(true, Ordering::SeqCst);
        // The permit goes back when dropped: once released, every request passes.
        let _ = hold.gate.acquire().await;
    }
    let (status, response_headers, payload, cut) = {
        let mut s = state.lock().unwrap();
        s.requests.push(request.clone());
        let key = format!("{method} {path}");
        if let Some(handler) = s.handlers.get(&key) {
            let (status, body) = handler(&request);
            (status, String::new(), body, None)
        } else if method == "GET" {
            match s.files.get(&path).cloned() {
                None => (404, String::new(), Vec::new(), None),
                Some(file) => {
                    let cut = s.cut_after.remove(&path);
                    let start = headers
                        .get("range")
                        .and_then(|r| r.strip_prefix("bytes="))
                        .and_then(|r| r.strip_suffix('-'))
                        .and_then(|r| r.parse::<usize>().ok());
                    match start {
                        Some(start) if start < file.len() => (
                            206,
                            format!(
                                "Content-Range: bytes {start}-{}/{}\r\n",
                                file.len() - 1,
                                file.len()
                            ),
                            file[start..].to_vec(),
                            cut,
                        ),
                        _ => (200, String::new(), file, cut),
                    }
                }
            }
        } else if s.fail_puts > 0 {
            s.fail_puts -= 1;
            (500, String::new(), Vec::new(), None)
        } else {
            (200, String::new(), b"{}".to_vec(), None)
        }
    };
    let reason = match status {
        200 => "OK",
        206 => "Partial Content",
        404 => "Not Found",
        _ => "Status",
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\n{response_headers}Connection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(header.as_bytes()).await?;
    match cut {
        Some(n) => {
            stream.write_all(&payload[..n.min(payload.len())]).await?;
            stream.flush().await?;
            // Abrupt close: the client sees a body shorter than Content-Length.
        }
        None => stream.write_all(&payload).await?,
    }
    stream.shutdown().await
}
