//! Part B adapters and integrations: the peripheral through the node simulated in Rust, the
//! WebSocket mailbox and the firmware's `pedal-node-sim` executable; the IoT agent with an
//! embedded broker (and without one); the orderly shutdown and its session log.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use glam::Vec3;
use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
use serde_json::{json, Value};
use starkpel_core::session_log::{verify_log_bytes, Verdict};
use starkpel_core::synth_hand::PoseKind;
use starkpel_runtime::edge::config::{AgentSection, PeripheralAdapter};

use crate::common::{hand_frame, prefix, schema_errors, validator, HAND_RESECT};
use crate::edge_support::{
    link_peripheral, play, scene_states, script_batches, server_validator, start_edge, Client,
    Fixture, Msg,
};

fn levels(connected: bool, clutch: bool, stop: bool) -> Value {
    json!({"connected": connected, "clutch_pressed": clutch, "stop_asserted": stop, "aux_pressed": false})
}

/// Opens a session in rehearsal mode with the retract tool through the controller.
async fn open_session(ctl: &mut Client, fx: &Fixture) {
    let mut steps = prefix("retract");
    steps.sort_by_key(|s| s["t_ms"].as_u64().unwrap_or(0));
    let doc = json!({
        "script_format": 1, "name": "open", "description": "open a session",
        "hand_frame_rate_hz": 60, "duration_ms": 400, "steps": steps
    });
    let script = serde_json::from_value(doc).unwrap();
    let batches = script_batches(&script, &fx.tc, 50);
    link_peripheral(ctl).await;
    play(ctl, &batches).await;
}

/// A pointing hand 5 cm above the tissue (tracked, grabs nothing; an open palm would be the
/// halt gesture).
fn idle_hand(frame_id: u64) -> Value {
    let p = HAND_RESECT + Vec3::new(0.0, 0.05, 0.0);
    serde_json::to_value(hand_frame(frame_id, 1, PoseKind::Point, p)).unwrap()
}

/// Sends `levels` and an idle hand every 20 ms (frame ids from `next_id`) until a
/// `scene_state` satisfies `pred`; returns it.
async fn hold_until(
    ctl: &mut Client,
    lv: &Value,
    secs: u64,
    next_id: &mut u64,
    mut pred: impl FnMut(&Value) -> bool,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    let mut last = Value::Null;
    while tokio::time::Instant::now() < deadline {
        *next_id += 1;
        ctl.send("hand_frame", 1, idle_hand(*next_id)).await;
        ctl.send("peripheral_state", 1, lv.clone()).await;
        for m in ctl.drain(Duration::from_millis(20)).await {
            match &m {
                Msg::Text(v) if v["type"] == "error" => panic!("unexpected error: {v}"),
                Msg::Text(v) if v["type"] == "scene_state" => {
                    if pred(&v["data"]) {
                        return v["data"].clone();
                    }
                    last = v["data"]["supervisor"].clone();
                }
                Msg::Close(code) => panic!("the server closed the controller connection: {code:?}"),
                _ => {}
            }
        }
    }
    panic!("no scene_state satisfied the condition while holding {lv}; last supervisor: {last}");
}

async fn peripheral_safety(adapter: PeripheralAdapter) {
    let fx = Fixture::new("edge-periph");
    let mut config = fx.config();
    config.io.peripheral = adapter;
    let edge = start_edge(config).await;
    let mut ctl = Client::connect(edge.local_addr, server_validator()).await;
    ctl.hello("controller").await;
    open_session(&mut ctl, &fx).await;
    let mut ids = 10_000u64;

    // Clutch held and a hand tracked: levels arrive, the session is interactive (`active`, or
    // `degraded` when a loaded machine makes the latency policy lower the quality: both allow
    // interaction, and the test must not depend on the machine's load).
    let interactive =
        |s: &Value| s["supervisor"]["state"] == "active" || s["supervisor"]["state"] == "degraded";
    let s = hold_until(&mut ctl, &levels(true, true, false), 5, &mut ids, |s| {
        s["peripheral"]["clutch_pressed"] == true
            && s["session"]["session_id"].is_string()
            && interactive(s)
    })
    .await;
    assert_eq!(s["peripheral"]["connected"], true);
    assert!(interactive(&s), "{}", s["supervisor"]);

    // Stop asserted: the supervisor stops, and a pinch on the tissue grabs nothing.
    let s = hold_until(&mut ctl, &levels(true, true, true), 5, &mut ids, |s| {
        s["supervisor"]["state"] == "stopped"
    })
    .await;
    assert_eq!(s["peripheral"]["stop_asserted"], true);
    let g = HAND_RESECT + Vec3::new(-0.015, 0.0, 0.0);
    let mut grabbed = false;
    for k in 0..60u64 {
        let p = g + Vec3::new(0.0, 0.0, 0.0003 * k as f32);
        let frame = hand_frame(ids + 1 + k, 1, PoseKind::Pinch, p);
        ctl.send("hand_frame", 1, serde_json::to_value(&frame).unwrap())
            .await;
        ctl.send("peripheral_state", 1, levels(true, true, true))
            .await;
        for st in scene_states(&ctl.drain(Duration::from_millis(16)).await) {
            assert!(!interactive(&st), "{}", st["supervisor"]);
            grabbed |= st["sim"]["grab_count"].as_u64().unwrap_or(0) > 0;
        }
    }
    assert!(!grabbed, "a grab happened while the stop was asserted");
    ids += 100;

    // The peripheral reads lost and the stop asserted (fail-safe), the supervisor stays
    // stopped: for the simulated node first by a cut of its node-to-host line, then (line
    // restored) because the controller stops sending; for the mailbox by silence.
    let check_lost = |s: &Value| {
        assert_eq!(s["peripheral"]["stop_asserted"], true);
        assert_eq!(s["peripheral"]["clutch_pressed"], false);
        assert!(!interactive(s), "{}", s["supervisor"]);
        let reasons = s["supervisor"]["reasons"].to_string();
        assert!(reasons.contains("peripheral_lost"), "{reasons}");
    };
    if adapter == PeripheralAdapter::SimNode {
        let s = hold_until(&mut ctl, &levels(false, false, true), 5, &mut ids, |s| {
            s["peripheral"]["connected"] == false
        })
        .await;
        check_lost(&s);
        hold_until(&mut ctl, &levels(true, false, false), 5, &mut ids, |s| {
            s["peripheral"]["connected"] == true
        })
        .await;
    }
    let m = ctl
        .wait_for(5, |m| {
            matches!(m, Msg::Text(v) if v["type"] == "scene_state" && v["data"]["peripheral"]["connected"] == false)
        })
        .await
        .expect("peripheral lost after the controller went silent");
    let Msg::Text(v) = m else { unreachable!() };
    check_lost(&v["data"]);
    if let Some(h) = &edge.hid_stats {
        assert!(h.frames_ok.load(Ordering::Relaxed) > 10);
        assert!(h.link_losses.load(Ordering::Relaxed) >= 1);
    }
    ctl.close().await;
    edge.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn peripheral_rust_sim_node_clutch_stop_and_cut() {
    peripheral_safety(PeripheralAdapter::SimNode).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn peripheral_websocket_mailbox_clutch_stop_and_timeout() {
    peripheral_safety(PeripheralAdapter::Websocket).await;
}

// ------------------------------------------------------------------- firmware executable

enum Located {
    Exe(PathBuf),
    Unavailable(String),
}

/// `PEDAL_NODE_SIM`, or a CMake build of `firmware/pedal-node` (like `starkpel-hid`'s tests).
fn locate_pedal_node_sim() -> Located {
    if let Some(path) = std::env::var_os("PEDAL_NODE_SIM") {
        let path = PathBuf::from(path);
        assert!(
            path.is_file(),
            "PEDAL_NODE_SIM={} is not a file",
            path.display()
        );
        return Located::Exe(path);
    }
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../firmware/pedal-node");
    if !source.join("CMakeLists.txt").is_file() {
        return Located::Unavailable(format!("no firmware sources at {}", source.display()));
    }
    let build = Path::new(env!("CARGO_TARGET_TMPDIR")).join("pedal-node-sim-build");
    let run = |args: &[&std::ffi::OsStr]| -> Result<(), String> {
        let out = Command::new("cmake")
            .args(args)
            .output()
            .map_err(|e| format!("cmake cannot run: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "cmake failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ))
        }
    };
    let built = run(&[
        "-S".as_ref(),
        source.as_os_str(),
        "-B".as_ref(),
        build.as_os_str(),
        "-DCMAKE_BUILD_TYPE=Release".as_ref(),
    ])
    .and_then(|()| {
        run(&[
            "--build".as_ref(),
            build.as_os_str(),
            "--target".as_ref(),
            "pedal-node-sim".as_ref(),
        ])
    });
    match built {
        Ok(()) if build.join("pedal-node-sim").is_file() => {
            Located::Exe(build.join("pedal-node-sim"))
        }
        Ok(()) => Located::Unavailable("CMake produced no pedal-node-sim".to_owned()),
        Err(e) => Located::Unavailable(e),
    }
}

struct NodeSim {
    child: Child,
    stdin: std::process::ChildStdin,
    lines: std::sync::mpsc::Receiver<String>,
    port: u16,
}

impl NodeSim {
    fn start(exe: &Path) -> NodeSim {
        let mut child = Command::new(exe)
            .args(["0", "--serial", "4242", "--hw-rev", "1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start pedal-node-sim");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let first = lines
            .recv_timeout(Duration::from_secs(10))
            .expect("LISTENING");
        let port = first
            .strip_prefix("LISTENING 127.0.0.1 ")
            .and_then(|p| p.trim().parse().ok())
            .unwrap_or_else(|| panic!("unexpected first line {first:?}"));
        NodeSim {
            child,
            stdin,
            lines,
            port,
        }
    }

    fn cmd(&mut self, c: &str) {
        writeln!(self.stdin, "{c}").unwrap();
        self.stdin.flush().unwrap();
        let reply = self
            .lines
            .recv_timeout(Duration::from_secs(5))
            .expect("reply");
        assert!(reply.starts_with("OK"), "{c}: {reply}");
    }
}

impl Drop for NodeSim {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn wait_peripheral(obs: &mut Client, mut pred: impl FnMut(&Value) -> bool) -> Value {
    let m = obs
        .wait_for(10, |m| {
            matches!(m, Msg::Text(v) if v["type"] == "scene_state" && pred(&v["data"]["peripheral"]))
        })
        .await
        .expect("peripheral levels");
    let Msg::Text(v) = m else { unreachable!() };
    v["data"]["peripheral"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn peripheral_firmware_executable_over_tcp() {
    let exe = match tokio::task::spawn_blocking(locate_pedal_node_sim)
        .await
        .unwrap()
    {
        Located::Exe(p) => p,
        Located::Unavailable(reason) => {
            eprintln!(
                "IGNORED peripheral_firmware_executable_over_tcp: {reason} (set PEDAL_NODE_SIM)"
            );
            return;
        }
    };
    let mut node = NodeSim::start(&exe);
    let fx = Fixture::new("edge-fw");
    let mut config = fx.config();
    config.io.peripheral = PeripheralAdapter::Tcp;
    config.io.peripheral_tcp_addr = Some(SocketAddr::from(([127, 0, 0, 1], node.port)));
    let edge = start_edge(config).await;
    let mut obs = Client::connect(edge.local_addr, server_validator()).await;
    let hello = obs.hello("observer").await;
    assert_eq!(hello["inputs"]["peripheral_state_accepted"], false);

    wait_peripheral(&mut obs, |p| p["connected"] == true).await;
    node.cmd("clutch 1");
    wait_peripheral(&mut obs, |p| p["clutch_pressed"] == true).await;
    node.cmd("stop 1");
    wait_peripheral(&mut obs, |p| {
        p["stop_asserted"] == true && p["connected"] == true
    })
    .await;
    node.cmd("stop 0");
    wait_peripheral(&mut obs, |p| p["stop_asserted"] == false).await;
    // The node goes away: lost, stop asserted, clutch released.
    drop(node);
    let p = wait_peripheral(&mut obs, |p| p["connected"] == false).await;
    assert_eq!(p["stop_asserted"], true);
    assert_eq!(p["clutch_pressed"], false);
    let h = edge.hid_stats.clone().unwrap();
    assert!(h.frames_ok.load(Ordering::Relaxed) > 10);
    obs.close().await;
    edge.shutdown().await;
}

// ------------------------------------------------------------------------------- agent

const PREFIX: &str = "starkpel/v1/acme/devices/table-01";

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Embedded rumqttd on an ephemeral port (same harness as `starkpel-agent`'s tests: the port
/// is checked to belong to this broker with a probe message).
async fn start_broker() -> u16 {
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
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            listening = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if !listening {
        return None;
    }
    let (client, mut eventloop) = AsyncClient::new(
        MqttOptions::new(format!("probe-{port}"), "127.0.0.1", port),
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
                Ok(Some(Notification::Forward(f)))
                    if f.publish.topic.as_ref() == probe_topic.as_bytes() =>
                {
                    return (true, probe_rx)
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
    std::mem::forget((probe_tx, probe_rx));
    reached.then_some(port)
}

type Seen = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

async fn cloud(port: u16) -> (AsyncClient, Seen, tokio::task::JoinHandle<()>) {
    let mut options = MqttOptions::new("cloud-observer", "127.0.0.1", port);
    options.set_max_packet_size(1024 * 1024, 1024 * 1024);
    let (client, mut eventloop) = AsyncClient::new(options, 100);
    let seen: Seen = Arc::default();
    let seen2 = Arc::clone(&seen);
    let sub = client.clone();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let mut ready_tx = Some(ready_tx);
    let task = tokio::spawn(async move {
        loop {
            match eventloop.poll().await {
                Ok(Event::Incoming(Packet::Publish(p))) => {
                    seen2
                        .lock()
                        .unwrap()
                        .push((p.topic.clone(), p.payload.to_vec()));
                }
                Ok(Event::Incoming(Packet::ConnAck(_))) => {
                    let _ = sub.try_subscribe(format!("{PREFIX}/#"), QoS::AtLeastOnce);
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
        .expect("cloud subscribed")
        .unwrap();
    (client, seen, task)
}

async fn wait_topic(seen: &Seen, suffix: &str, secs: u64) -> Vec<Value> {
    let topic = format!("{PREFIX}/{suffix}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let found: Vec<Value> = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, _)| *t == topic)
            .map(|(_, p)| serde_json::from_slice(p).unwrap_or(Value::Null))
            .collect();
        if !found.is_empty() {
            return found;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "nothing on {suffix}; seen: {:?}",
            seen.lock()
                .unwrap()
                .iter()
                .map(|(t, _)| t.clone())
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn agent_section(port: u16, data: PathBuf) -> AgentSection {
    AgentSection {
        enabled: true,
        tenant_id: "acme".to_owned(),
        device_id: "table-01".to_owned(),
        data_dir: data,
        mqtt_host: "127.0.0.1".to_owned(),
        mqtt_port: port,
        tls: None,
        trusted_keys: Vec::new(),
        permit_refresh_ms: 300,
        clock_rtc_backed: true,
        http: None,
    }
}

fn now_rfc3339() -> String {
    use starkpel_core::time::WallClock;
    starkpel_core::time::SystemWallClock.now_utc().to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_publishes_and_applies_the_shadow_with_an_embedded_broker() {
    let port = start_broker().await;
    let (client, seen, task) = cloud(port).await;
    let fx = Fixture::new("edge-agent");
    let mut config = fx.config();
    config.runtime.session.ticket_required = true;
    config.agent = Some(agent_section(port, fx.work.path().join("agent")));
    let edge = start_edge(config).await;
    let envelope = validator("mqtt-envelope");

    // Presence and reported shadow, per schema.
    let presence = wait_topic(&seen, "presence", 15).await;
    for p in &presence {
        assert!(schema_errors(&envelope, p).is_empty(), "{p}");
    }
    assert!(
        presence.iter().any(|p| p["data"]["status"] == "online"),
        "{presence:?}"
    );
    let reported = wait_topic(&seen, "state/reported", 15).await;
    for r in &reported {
        assert!(
            schema_errors(&envelope, r).is_empty(),
            "{:?}\n{r}",
            schema_errors(&envelope, r)
        );
    }

    // Desired: low quality, telemetry every second.
    let desired = json!({
        "schema": "shadow-desired/1",
        "tenant_id": "acme",
        "device_id": "table-01",
        "boot_id": "3c1f0b9a-6d2e-4f7a-9b8c-5d4e3f2a1b0c",
        "seq": 0,
        "ts": now_rfc3339(),
        "data": {
            "version": 1,
            "sim": {"quality": "low"},
            "telemetry": {"period_s": 1},
            "cases": [],
            "software": {"channel": "stable", "target_version": null},
            "tickets": [],
            "revoked_ticket_ids": [],
            "withdrawn_cases": []
        }
    });
    assert!(schema_errors(&envelope, &desired).is_empty());
    client
        .publish(
            format!("{PREFIX}/state/desired"),
            QoS::AtLeastOnce,
            true,
            serde_json::to_vec(&desired).unwrap(),
        )
        .await
        .unwrap();

    // The quality reaches the engine: 4 substeps per step at `low`.
    let mut obs = Client::connect(edge.local_addr, server_validator()).await;
    obs.hello("observer").await;
    obs.wait_for(10, |m| matches!(m, Msg::Text(v) if v["type"] == "scene_state" && v["data"]["sim"]["substeps"] == 4))
        .await
        .expect("quality low applied (4 substeps)");
    assert_eq!(edge.agent().unwrap().integration().period_s(), 1);

    // Latency telemetry measured by the loop, per schema.
    let latency = wait_topic(&seen, "telemetry/latency", 15).await;
    for l in &latency {
        assert!(
            schema_errors(&envelope, l).is_empty(),
            "{:?}\n{l}",
            schema_errors(&envelope, l)
        );
    }
    let metrics = wait_topic(&seen, "telemetry/metrics", 15).await;
    for m in &metrics {
        assert!(
            schema_errors(&envelope, m).is_empty(),
            "{:?}\n{m}",
            schema_errors(&envelope, m)
        );
    }

    // Without a ticket for this case, start_session is refused after the agent's check.
    let mut ctl = Client::connect(edge.local_addr, server_validator()).await;
    let hello = ctl.hello("controller").await;
    assert_eq!(hello["session"]["ticket_required"], true);
    let case_ref = serde_json::to_value(fx.tc.case.case_ref()).unwrap();
    ctl.send(
        "command",
        1,
        json!({"name": "confirm_case_identity", "params": case_ref}),
    )
    .await;
    ctl.send(
        "command",
        2,
        json!({"name": "set_operator", "params": {"user_id": "surgeon-a"}}),
    )
    .await;
    let seq = ctl
        .send("command", 3, json!({"name": "start_session", "params": {}}))
        .await;
    let m = ctl
        .wait_for(10, |m| matches!(m, Msg::Text(v) if v["type"] == "event" && v["data"]["kind"] == "command_result" && v["data"]["ref_seq"] == seq))
        .await
        .expect("start_session result");
    let Msg::Text(v) = m else { unreachable!() };
    assert_eq!(v["data"]["status"], "rejected", "{v}");

    // Self-test through the command handler.
    let outcomes = {
        use starkpel_agent::traits::CommandHandler;
        use starkpel_core::mqtt::SelfTest;
        edge.agent().unwrap().integration().run_self_test(&[
            SelfTest::Runtime,
            SelfTest::Storage,
            SelfTest::CaseStore,
            SelfTest::Clock,
        ])
    };
    assert!(outcomes.iter().all(|o| o.passed), "{outcomes:?}");
    let diag = {
        use starkpel_agent::traits::CommandHandler;
        edge.agent()
            .unwrap()
            .integration()
            .collect_diagnostics(true, 65_536)
            .unwrap()
    };
    let diag = String::from_utf8(diag).unwrap();
    assert!(!diag.contains(&fx.tc.case.case_summary().title));

    ctl.close().await;
    obs.close().await;
    edge.shutdown().await;
    // Offline presence once the agent stops.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let all = wait_topic(&seen, "presence", 1).await;
        if all.iter().any(|p| p["data"]["status"] == "offline") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no offline presence"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_without_broker_the_runtime_still_works() {
    let fx = Fixture::new("edge-nobroker");
    let mut config = fx.config();
    config.agent = Some(agent_section(free_port(), fx.work.path().join("agent")));
    let edge = start_edge(config).await;
    let mut ctl = Client::connect(edge.local_addr, server_validator()).await;
    ctl.hello("controller").await;
    open_session(&mut ctl, &fx).await;
    let states = scene_states(&ctl.drain(Duration::from_millis(500)).await);
    assert!(states.len() > 10);
    assert!(states.last().unwrap()["session"]["session_id"].is_string());
    assert!(!edge.agent().unwrap().handle().status().connected);
    ctl.close().await;
    let report = edge.shutdown().await;
    assert!(report.loop_joined);
    assert!(report.stats.ticks > 60);
}

// ---------------------------------------------------------------------------- shutdown

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_ends_the_session_and_closes_a_valid_log() {
    let fx = Fixture::new("edge-shutdown");
    let edge = start_edge(fx.config()).await;
    let sessions = edge.sessions_dir.clone();
    let mut ctl = Client::connect(edge.local_addr, server_validator()).await;
    ctl.hello("controller").await;
    let mut obs = Client::connect(edge.local_addr, server_validator()).await;
    obs.hello("observer").await;
    open_session(&mut ctl, &fx).await;
    let states = scene_states(&ctl.drain(Duration::from_millis(300)).await);
    let session_id = states.last().unwrap()["session"]["session_id"]
        .as_str()
        .expect("session open")
        .to_owned();
    let report = edge.shutdown().await;
    assert!(report.loop_joined);
    assert!(report.log_written);
    assert_eq!(report.stats.recorder_errors, 0);
    // Clients are told the server is going away.
    assert_eq!(obs.expect_close().await, Some(1001));
    let log = std::fs::read(sessions.join(format!("{session_id}.jsonl"))).expect("log file");
    let verify = verify_log_bytes(&log);
    assert_eq!(verify.verdict, Verdict::Complete, "{verify:?}");
    let last_line = log.split(|b| *b == b'\n').rfind(|l| !l.is_empty()).unwrap();
    let last: Value = serde_json::from_slice(last_line).unwrap();
    assert_eq!(last["kind"], "session_end", "{last}");
    assert_eq!(last["data"]["reason"], "shutdown", "{last}");
    let records = validator("session-log-record");
    for line in log.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let doc: Value = serde_json::from_slice(line).unwrap();
        assert!(schema_errors(&records, &doc).is_empty(), "{doc}");
    }
}
