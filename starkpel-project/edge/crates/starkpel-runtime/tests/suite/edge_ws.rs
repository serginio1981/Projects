//! Part B over the network: the WebSocket protocol end to end (every text message validated
//! against `ws-server-message`, binaries decoded with `starkpel-core::ws`), the view set of
//! `hello` against `view-set-description`, a slow client, hostile clients and the HTTP
//! routes.

use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use starkpel_core::ws::binary::BinaryFrame;
use starkpel_runtime::edge::config::PeripheralAdapter;

use crate::common::{schema_errors, validator};
use crate::edge_support::{
    http_get, link_peripheral, play, scene_states, script_batches, server_validator, start_edge,
    Client, Fixture, Msg,
};
use crate::end_to_end::scenario_script;

fn max_displacement(a: &[[f32; 3]], b: &[[f32; 3]]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(p, q)| {
            let d = [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
        })
        .fold(0.0, f32::max)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_end_to_end_grab_and_resection() {
    let fx = Fixture::new("edge-e2e");
    let mut config = fx.config();
    // Peripheral through the serial protocol of the node simulated in Rust.
    config.io.peripheral = PeripheralAdapter::SimNode;
    let edge = start_edge(config).await;
    let v = server_validator();

    // An observer first, then the controller.
    let mut observer = Client::connect(edge.local_addr, v.clone()).await;
    let hello_o = observer.hello("observer").await;
    assert_eq!(hello_o["granted_role"], "observer");
    let mut ctl = Client::connect(edge.local_addr, v.clone()).await;
    let hello = ctl.hello("controller").await;
    assert_eq!(hello["granted_role"], "controller");
    assert_eq!(hello["protocol_version"], 1);
    assert_eq!(hello["tick_rate_hz"], 120);
    assert_eq!(hello["binary"]["particle_positions"], true);
    assert_eq!(hello["binary"]["surface_topology"], true);
    assert_eq!(hello["inputs"]["hand_frames_accepted"], true);
    assert_eq!(hello["inputs"]["peripheral_state_accepted"], true);
    let summary = fx.tc.case.case_summary();
    assert_eq!(hello["case"]["title"], summary.title.as_str());
    assert_eq!(hello["case"]["case_version"], summary.case_version);
    assert_eq!(
        hello["case"]["manifest_sha256"],
        summary.manifest_sha256.to_string()
    );
    assert_eq!(hello["case"]["signature_verified"], true);
    assert_eq!(hello["runtime_boot_id"], edge.boot_id.to_string());

    // ADDENDUM: the view set actually sent validates against its own schema.
    let view_set_schema = validator("view-set-description");
    let errors = schema_errors(&view_set_schema, &hello["display"]["view_set"]);
    assert!(errors.is_empty(), "view set: {errors:?}");

    // The topology of the case comes first on a new connection.
    let first_topology = ctl
        .wait_for(5, |m| {
            matches!(m, Msg::Binary(BinaryFrame::SurfaceTopology { .. }))
        })
        .await
        .expect("initial SURFACE_TOPOLOGY");
    let Msg::Binary(BinaryFrame::SurfaceTopology {
        version: v0,
        indices,
        ..
    }) = first_topology
    else {
        unreachable!()
    };
    assert!(!indices.is_empty() && indices.len() % 3 == 0);

    // The scripted controller: retract, then resect (stop before end_session).
    let script = scenario_script();
    let batches = script_batches(&script, &fx.tc, 7_300 * 120 / 1000);
    link_peripheral(&mut ctl).await;
    let seen = play(&mut ctl, &batches).await;
    let mut more = ctl.drain(Duration::from_millis(500)).await;
    let mut all = seen;
    all.append(&mut more);

    let states = scene_states(&all);
    assert!(states.len() > 300, "scene_state frames: {}", states.len());
    let particle_count = states[0]["sim"]["particle_count"].as_u64().unwrap();

    // Positions: one per frame with the right count and the topology version of the frame.
    let mut positions: Vec<(u64, u32, Vec<[f32; 3]>)> = Vec::new();
    let mut topology_versions = vec![v0];
    for m in &all {
        match m {
            Msg::Binary(BinaryFrame::ParticlePositions {
                tick,
                version,
                positions: p,
            }) => {
                assert_eq!(p.len() as u64, particle_count);
                positions.push((*tick, *version, p.clone()));
            }
            Msg::Binary(BinaryFrame::SurfaceTopology { version, .. }) => {
                topology_versions.push(*version);
            }
            _ => {}
        }
    }
    assert!(
        positions.len() > 300,
        "positions frames: {}",
        positions.len()
    );
    // ws-protocol §8: SURFACE_TOPOLOGY (if any), PARTICLE_POSITIONS and scene_state of a frame
    // carry the same tick, in that order. The binaries sent on connecting (before the first
    // scene_state) are the snapshot of the moment and are not part of a frame.
    let mut pending: Vec<(&str, u64, u32)> = Vec::new();
    let mut first_state_seen = false;
    let mut frames_with_binaries = 0usize;
    for m in &all {
        match m {
            Msg::Binary(BinaryFrame::ParticlePositions { tick, version, .. }) => {
                pending.push(("positions", *tick, *version));
            }
            Msg::Binary(BinaryFrame::SurfaceTopology { tick, version, .. }) => {
                pending.push(("topology", *tick, *version));
            }
            Msg::Text(v) if v["type"] == "scene_state" => {
                let tick = v["data"]["tick"].as_u64().unwrap();
                let version = v["data"]["sim"]["topology_version"].as_u64().unwrap();
                if first_state_seen && !pending.is_empty() {
                    frames_with_binaries += 1;
                    for (kind, t, ver) in &pending {
                        assert_eq!(*t, tick, "{kind} tick {t} before scene_state tick {tick}");
                        assert_eq!(u64::from(*ver), version, "{kind} version at tick {tick}");
                    }
                }
                first_state_seen = true;
                pending.clear();
            }
            _ => {}
        }
    }
    assert!(
        frames_with_binaries > 300,
        "frames whose binaries were checked: {frames_with_binaries}"
    );

    // Commands: all applied; the controller sees its ref_seq, the observer sees null.
    let results: Vec<&Value> = all
        .iter()
        .filter_map(|m| match m {
            Msg::Text(v) if v["type"] == "event" && v["data"]["kind"] == "command_result" => {
                Some(&v["data"])
            }
            _ => None,
        })
        .collect();
    assert!(results.len() >= 7, "command results: {}", results.len());
    for r in &results {
        assert_eq!(r["status"], "applied", "{r}");
        assert!(
            r["ref_seq"].is_u64(),
            "controller copy without ref_seq: {r}"
        );
    }

    // The grab moved particles.
    let grabbing: Vec<u64> = states
        .iter()
        .filter(|s| s["sim"]["grab_count"].as_u64().unwrap_or(0) > 0)
        .map(|s| s["tick"].as_u64().unwrap())
        .collect();
    assert!(!grabbing.is_empty(), "no grab seen");
    let before = positions
        .iter()
        .rfind(|(t, _, _)| *t < grabbing[0])
        .expect("positions before the grab");
    let during = positions
        .iter()
        .rfind(|(t, _, _)| *t <= *grabbing.last().unwrap())
        .expect("positions during the grab");
    let moved = max_displacement(&before.2, &during.2);
    assert!(moved > 0.001, "the grab moved particles by only {moved} m");

    // The resection removed volume and changed the topology version, announced by a new
    // SURFACE_TOPOLOGY frame.
    let last = states.last().unwrap();
    let removed = last["sim"]["removed_volume_mm3"].as_f64().unwrap();
    assert!(removed > 0.0, "nothing removed");
    let v_last = last["sim"]["topology_version"].as_u64().unwrap();
    assert!(v_last > u64::from(v0), "topology version unchanged");
    assert!(topology_versions.iter().any(|v| u64::from(*v) == v_last));

    // latency_report at 1 Hz.
    let reports = all.iter().filter(|m| m.is_type("latency_report")).count();
    assert!(reports >= 5, "latency reports: {reports}");

    // ping / pong.
    let ping_seq = ctl.send("ping", 42, json!({})).await;
    let pong = ctl.wait_for(5, |m| m.is_type("pong")).await.expect("pong");
    let Msg::Text(pong) = pong else {
        unreachable!()
    };
    assert_eq!(pong["data"]["ping_seq"], ping_seq);
    assert_eq!(pong["data"]["ping_t_ns"], 42);

    // The observer got the same results with ref_seq null.
    let obs = observer.drain(Duration::from_millis(300)).await;
    let obs_results: Vec<&Value> = obs
        .iter()
        .filter_map(|m| match m {
            Msg::Text(v) if v["type"] == "event" && v["data"]["kind"] == "command_result" => {
                Some(&v["data"])
            }
            _ => None,
        })
        .collect();
    assert!(!obs_results.is_empty());
    assert!(obs_results.iter().all(|r| r["ref_seq"].is_null()));
    assert!(observer.texts_validated > 100 && ctl.texts_validated > 300);
    let hid = edge.hid_stats.clone().expect("hid-io thread");
    assert!(hid.frames_ok.load(std::sync::atomic::Ordering::Relaxed) > 100);

    let (status, body) = http_get(edge.local_addr, "/healthz").await;
    assert_eq!(status, 200);
    assert_eq!(body, br#"{"status":"ok"}"#);
    let validated = ctl.texts_validated + observer.texts_validated;
    ctl.close().await;
    observer.close().await;
    let report = edge.shutdown().await;
    assert!(report.loop_joined);
    eprintln!(
        "e2e: {} text messages validated, {} position frames, removed {removed:.1} mm3, ticks {} lost {}",
        validated,
        positions.len(),
        report.stats.ticks,
        report.stats.ticks_lost
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_client_loses_frames_without_delaying_the_loop() {
    let fx = Fixture::new("edge-slow");
    let mut config = fx.config();
    // A small kernel buffer, so the client that does not read falls behind within seconds.
    config.server.send_buffer_bytes = 8192;
    let edge = start_edge(config).await;
    let v = server_validator();

    // A client that never reads, with a tiny receive buffer.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    let stream = socket.connect(edge.local_addr).await.unwrap();
    let (ws, _) = tokio_tungstenite::client_async(
        format!("ws://{}/ws/v1", edge.local_addr),
        tokio_tungstenite::MaybeTlsStream::Plain(stream),
    )
    .await
    .unwrap();
    let mut slow = Client::from_stream(ws, v.clone());
    slow.hello("observer").await;
    let slow_id = edge.hub.conn_stats().iter().map(|c| c.id).max().unwrap();

    // A normal client reading everything.
    let mut fast = Client::connect(edge.local_addr, v.clone()).await;
    fast.hello("observer").await;

    let before = edge.stats.snapshot();
    let t0 = std::time::Instant::now();
    let got = fast.drain(Duration::from_secs(4)).await;
    let elapsed = t0.elapsed();
    let after = edge.stats.snapshot();

    let ticks = after.ticks - before.ticks;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let expected = (elapsed.as_secs_f64() * 120.0) as u64;
    let lost = after.ticks_lost - before.ticks_lost;
    let slow_stats = edge
        .hub
        .conn_stats()
        .into_iter()
        .find(|c| c.id == slow_id)
        .expect("slow connection still open");
    let fast_frames = scene_states(&got).len();
    eprintln!(
        "slow client: ticks {ticks}/{expected}, lost {lost}, slow frames dropped {}, sent {}, fast frames {fast_frames}",
        slow_stats.frames_dropped, slow_stats.frames_sent
    );
    assert!(
        ticks * 10 >= expected * 9,
        "loop slowed: {ticks} of {expected}"
    );
    assert!(
        lost * 100 <= ticks,
        "ticks lost while a client did not read: {lost}"
    );
    assert!(
        slow_stats.frames_dropped > 0,
        "no frame dropped for the slow client"
    );
    assert!(
        fast_frames >= 180,
        "the reading client got {fast_frames} frames in 4 s"
    );
    assert_eq!(edge.hub.closed_slow(), 0);
    fast.close().await;
    drop(slow);
    edge.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hostile_clients_get_errors_and_are_disconnected() {
    let fx = Fixture::new("edge-hostile");
    let edge = start_edge(fx.config()).await;
    let v = server_validator();
    let addr = edge.local_addr;

    // First message not hello: hello_required, close 1008.
    let mut c = Client::connect(addr, v.clone()).await;
    c.send("ping", 1, json!({})).await;
    c.expect_error("hello_required").await;
    assert_eq!(c.expect_close().await, Some(1008));

    // Before hello the server sends only its hello (seq 0) or a fatal error: invalid JSON or
    // a binary frame as the first message is hello_required, close 1008.
    for first in [None, Some(vec![1u8, 2, 3])] {
        let mut c = Client::connect(addr, v.clone()).await;
        match &first {
            None => c.send_raw("{not json".to_owned()).await,
            Some(bytes) => c.send_binary(bytes.clone()).await,
        }
        let data = c.expect_error("hello_required").await;
        assert_eq!(data["fatal"], true);
        assert_eq!(c.expect_close().await, Some(1008));
    }

    // After hello: invalid JSON, unknown type, binary frame: errors, the connection stays
    // usable.
    let mut c = Client::connect(addr, v.clone()).await;
    c.hello("controller").await;
    c.send_raw("{not json".to_owned()).await;
    c.expect_error("invalid_json").await;
    c.send_binary(vec![1, 2, 3]).await;
    c.expect_error("invalid_message").await;
    c.send("teleport", 1, json!({})).await;
    c.expect_error("unknown_type").await;
    c.send("hello", 1, json!({"protocol": "starkpel-ws", "protocol_versions": [1], "client": {"name": "x", "version": "0.1.0"}, "role": "controller", "binary": {"particle_positions": false, "surface_topology": false}})).await;
    c.expect_error("duplicate_hello").await;
    let seq = c.send("ping", 7, json!({})).await;
    let pong = c
        .wait_for(5, |m| m.is_type("pong"))
        .await
        .expect("still alive");
    let Msg::Text(pong) = pong else {
        unreachable!()
    };
    assert_eq!(pong["data"]["ping_seq"], seq);

    // A second controller is granted observer; its hand_frame is not permitted.
    let mut o = Client::connect(addr, v.clone()).await;
    let hello = o.hello("controller").await;
    assert_eq!(hello["granted_role"], "observer");
    let frame = json!({"frame_id": 1, "t_capture_ns": 1, "source": "sim.ws", "hands": []});
    o.send("hand_frame", 2, frame.clone()).await;
    let err = o.expect_error("not_permitted").await;
    assert!(err["ref_seq"].is_u64());
    o.send(
        "command",
        3,
        json!({"name": "set_tool", "params": {"tool": "resect"}}),
    )
    .await;
    o.expect_error("not_permitted").await;

    // A message over 262 144 bytes: message_too_large, close 1009.
    let mut big = Client::connect(addr, v.clone()).await;
    big.hello("observer").await;
    big.send_raw(format!(
        r#"{{"type":"ping","seq":1,"t_ns":1,"data":{{"pad":"{}"}}}}"#,
        "x".repeat(300_000)
    ))
    .await;
    big.expect_error("message_too_large").await;
    assert_eq!(big.expect_close().await, Some(1009));

    // Persistent garbage: rate_limited, close 1008.
    let mut g = Client::connect(addr, v.clone()).await;
    g.hello("observer").await;
    for _ in 0..20 {
        g.send_raw("garbage".to_owned()).await;
    }
    let msgs = g.drain(Duration::from_secs(3)).await;
    let codes: Vec<String> = msgs
        .iter()
        .filter_map(|m| match m {
            Msg::Text(v) if v["type"] == "error" => {
                Some(v["data"]["code"].as_str().unwrap().to_owned())
            }
            _ => None,
        })
        .collect();
    assert!(
        codes.iter().filter(|c| *c == "invalid_json").count() >= 16,
        "{codes:?}"
    );
    assert_eq!(codes.last().map(String::as_str), Some("rate_limited"));
    assert_eq!(g.closed, Some(Some(1008)));

    // The loop never noticed.
    assert!(edge.stats.snapshot().running);
    c.close().await;
    edge.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_serves_the_manifest_and_blobs_and_refuses_traversal() {
    let fx = Fixture::new("edge-http");
    let edge = start_edge(fx.config()).await;
    let addr = edge.local_addr;

    let (status, body) = http_get(addr, "/healthz").await;
    assert_eq!(
        (status, body.as_slice()),
        (200, br#"{"status":"ok"}"#.as_slice())
    );

    let manifest_file = std::fs::read(fx.bundle().join("manifest.json")).unwrap();
    let (status, body) = http_get(addr, "/api/v1/case/manifest").await;
    assert_eq!(status, 200);
    assert_eq!(body, manifest_file);
    assert_eq!(
        hex::encode(Sha256::digest(&body)),
        fx.tc.case.manifest_sha256().to_string()
    );

    let manifest: Value = serde_json::from_slice(&manifest_file).unwrap();
    let blobs = manifest["blobs"].as_object().expect("blobs");
    assert!(!blobs.is_empty());
    for (name, blob) in blobs {
        let (status, body) = http_get(addr, &format!("/api/v1/case/blobs/{name}")).await;
        assert_eq!(status, 200, "{name}");
        let file = std::fs::read(fx.bundle().join(blob["path"].as_str().unwrap())).unwrap();
        assert_eq!(body, file, "{name}");
        assert_eq!(
            hex::encode(Sha256::digest(&body)),
            blob["sha256"].as_str().unwrap()
        );
    }

    for path in [
        "/api/v1/case/blobs/../manifest.json",
        "/api/v1/case/blobs/..%2Fmanifest.json",
        "/api/v1/case/blobs/%2e%2e%2fmanifest.json",
        "/api/v1/case/blobs/..%5Cmanifest.json",
        "/api/v1/case/blobs/manifest.json",
        "/api/v1/case/blobs/SIM_NODES",
        "/api/v1/case/blobs/%2Fetc%2Fpasswd",
        "/api/v1/case/blobs/",
        "/api/v1/case/blobs/no_such_blob",
    ] {
        let (status, body) = http_get(addr, path).await;
        assert_eq!(status, 404, "{path}");
        assert!(body.is_empty() || !body.starts_with(b"{\"format"), "{path}");
    }
    edge.shutdown().await;
}
