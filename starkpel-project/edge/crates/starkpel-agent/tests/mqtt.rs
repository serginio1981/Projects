//! MQTT integration against an embedded rumqttd broker (ephemeral port).

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use common::*;
use serde_json::{json, Value};
use starkpel_agent::agent::{self, AgentHandle, Integrations};
use starkpel_agent::tickets::SessionDenial;
use starkpel_agent::traits::{DirSessionSource, HealthSnapshot, SimRuntime, TelemetrySource};
use starkpel_core::common::{CaseRef, RaisedCleared, Severity};
use starkpel_core::crypto::Sha256Hex;
use starkpel_core::ids::{CanonicalUuid, CaseId, SessionId, UserId};
use starkpel_core::mqtt::{AlarmCode, DeviceEvent, TelemetryLatency};
use starkpel_core::time::Timestamp;
use starkpel_scene::test_support::TestSigner;

fn data(seen: &Seen) -> Value {
    seen.json()["data"].clone()
}

fn presence(seen: &Seen) -> (String, String) {
    let d = data(seen);
    (
        d["status"].as_str().unwrap_or("").to_owned(),
        d["reason"].as_str().unwrap_or("").to_owned(),
    )
}

async fn retained_presence(port: u16, id: &str) -> (String, String) {
    let late = Observer::connect(port, id).await;
    late.wait_for(5, |o| {
        o.on("presence")
            .into_iter()
            .find(|s| s.retain)
            .map(|s| presence(&s))
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn presence_online_is_retained_and_will_fires_on_abrupt_cut() {
    let broker = start_broker().await;
    let proxy = Proxy::start(broker).await;
    let cloud = Observer::connect(broker, "cloud-presence").await;
    let dir = TempDir::new("presence");
    let signer = TestSigner::generate("test-key-1");
    let rig = rig(dir.path());
    let agent = start_agent(config(proxy.port, dir.path(), trust_for(&signer)), &rig).await;

    cloud
        .wait_for(10, |o| {
            o.on("presence")
                .iter()
                .any(|s| presence(s) == ("online".into(), "connected".into()))
                .then_some(())
        })
        .await;
    // A client that subscribes later gets the retained `online`.
    assert_eq!(
        retained_presence(broker, "late-1").await,
        ("online".into(), "connected".into())
    );

    // Abrupt network loss: the broker publishes the retained will.
    proxy.cut();
    cloud
        .wait_for(10, |o| {
            o.on("presence")
                .iter()
                .any(|s| presence(s) == ("offline".into(), "connection_lost".into()))
                .then_some(())
        })
        .await;
    assert_eq!(
        retained_presence(broker, "late-2").await,
        ("offline".into(), "connection_lost".into())
    );

    // Back online after the cut, with a reconnection counted.
    proxy.restore();
    wait_until(
        10,
        || agent.status().connected && agent.status().reconnects_total == 1,
        "reconnect",
    )
    .await;
    assert_eq!(
        retained_presence(broker, "late-3").await,
        ("online".into(), "connected".into())
    );

    // Graceful stop: retained `offline` with reason `graceful_shutdown`, and no will.
    cloud.clear();
    agent.shutdown().await.unwrap();
    assert_eq!(
        retained_presence(broker, "late-4").await,
        ("offline".into(), "graceful_shutdown".into())
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        cloud
            .on("presence")
            .iter()
            .all(|s| presence(s).1 != "connection_lost"),
        "the will must not fire after a graceful DISCONNECT"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shadow_round_trip_with_old_repeated_invalid_and_unknown_members() {
    let broker = start_broker().await;
    let cloud = Observer::connect(broker, "cloud-shadow").await;
    let dir = TempDir::new("shadow");
    let signer = TestSigner::generate("test-key-1");
    let rig = rig(dir.path());
    let agent = start_agent(config(broker, dir.path(), trust_for(&signer)), &rig).await;
    wait_until(10, || agent.status().connected, "connected").await;

    let reported_with = |applied: u64| {
        move |o: &Observer| {
            o.on("state/reported")
                .into_iter()
                .map(|s| data(&s))
                .find(|d| d["desired_version_applied"] == json!(applied))
        }
    };
    // First reported, before any desired.
    let first = cloud.wait_for(10, reported_with(0)).await;
    assert!(first["version"].as_u64().unwrap() >= 1);

    cloud.publish_desired(desired_data(3, 30)).await;
    let r = cloud.wait_for(10, reported_with(3)).await;
    assert_eq!(r["telemetry"]["period_s"], json!(30));
    assert_eq!(r["sim"]["quality"], json!("high"));
    assert_eq!(r["desired_error"], Value::Null);

    // Older version: ignored, nothing new is reported about it.
    cloud.publish_desired(desired_data(2, 99)).await;
    // Unknown top-level members are ignored and reported (ascending).
    let mut unknown = desired_data(4, 20);
    unknown["zeta"] = json!(true);
    unknown["alpha"] = json!({"x": 1});
    cloud.publish_desired(unknown).await;
    let r = cloud.wait_for(10, reported_with(4)).await;
    assert_eq!(r["desired_ignored_fields"], json!(["alpha", "zeta"]));
    assert_eq!(r["telemetry"]["period_s"], json!(20));
    // Version 2 never took effect.
    assert!(rig.runtime.applied().iter().all(|(_, t)| t.period_s != 99));

    // Invalid: error with its version, previous state stays.
    cloud.publish_desired(desired_data(5, 0)).await;
    let r = cloud
        .wait_for(10, |o| {
            o.on("state/reported")
                .into_iter()
                .map(|s| data(&s))
                .find(|d| d["desired_error"]["version"] == json!(5))
        })
        .await;
    assert_eq!(r["desired_error"]["code"], json!("invalid_message"));
    assert_eq!(r["desired_version_applied"], json!(4));
    assert_eq!(r["telemetry"]["period_s"], json!(20));
    // Reported *and* counted as discarded (contract mqtt-topics §6.1); the old version 2 and
    // the unknown members are not discards.
    wait_until(
        5,
        || agent.status().discarded_total == 1,
        "invalid desired counted",
    )
    .await;

    // The runtime refuses: apply_failed, version unchanged.
    rig.runtime.refuse_apply(Some("simulated refusal"));
    cloud.publish_desired(desired_data(6, 15)).await;
    let r = cloud
        .wait_for(10, |o| {
            o.on("state/reported")
                .into_iter()
                .map(|s| data(&s))
                .find(|d| d["desired_error"]["code"] == json!("apply_failed"))
        })
        .await;
    assert_eq!(r["desired_version_applied"], json!(4));

    // Reported versions strictly increase.
    let versions: Vec<u64> = cloud
        .on("state/reported")
        .iter()
        .map(|s| data(s)["version"].as_u64().unwrap())
        .collect();
    assert!(versions.windows(2).all(|w| w[0] < w[1]), "{versions:?}");
    agent.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn duplicate_command_is_executed_once_and_expiry_and_unknown_are_answered() {
    let broker = start_broker().await;
    let cloud = Observer::connect(broker, "cloud-cmd").await;
    let dir = TempDir::new("cmd");
    let signer = TestSigner::generate("test-key-1");
    let rig = rig(dir.path());
    let agent = start_agent(config(broker, dir.path(), trust_for(&signer)), &rig).await;
    wait_until(10, || agent.status().connected, "connected").await;

    let id = CanonicalUuid::random().to_string();
    let responses = |id: String| {
        move |o: &Observer| -> Vec<String> {
            o.on(&format!("cmd/res/{id}"))
                .iter()
                .map(|s| data(s)["status"].as_str().unwrap().to_owned())
                .collect()
        }
    };
    cloud
        .command(&id, "run_self_test", json!({"tests": ["storage", "clock"]}))
        .await;
    cloud
        .wait_for(10, |o| {
            let r = responses(id.clone())(o);
            (r == ["accepted", "succeeded"]).then_some(())
        })
        .await;
    // Re-delivery of the same cmd_id: last response republished, not executed again.
    cloud
        .command(&id, "run_self_test", json!({"tests": ["storage", "clock"]}))
        .await;
    cloud
        .wait_for(10, |o| {
            let r = responses(id.clone())(o);
            (r == ["accepted", "succeeded", "succeeded"]).then_some(())
        })
        .await;
    assert_eq!(rig.runtime.self_test_runs(), 1);
    let last = cloud.on(&format!("cmd/res/{id}")).pop().unwrap();
    assert_eq!(
        data(&last)["detail"]["result"]["tests"]["clock"],
        json!("pass")
    );

    // Ping: immediate succeeded without accepted.
    let ping = CanonicalUuid::random().to_string();
    cloud.command(&ping, "ping", json!({})).await;
    cloud
        .wait_for(10, |o| {
            (responses(ping.clone())(o) == ["succeeded"]).then_some(())
        })
        .await;

    // Expired: the table clock (10:00) is past expires_at (09:59:30). The clock is not set
    // back during the test: a large step back would (correctly) make it unreliable.
    let late = CanonicalUuid::random().to_string();
    cloud
        .command_at(
            &late,
            "ping",
            json!({}),
            "2026-03-02T09:58:00Z",
            "2026-03-02T09:59:30Z",
        )
        .await;
    cloud
        .wait_for(10, |o| {
            (responses(late.clone())(o) == ["expired"]).then_some(())
        })
        .await;
    // Exactly at expires_at is expired too (the boundary is exclusive).
    let edge = CanonicalUuid::random().to_string();
    cloud
        .command_at(&edge, "ping", json!({}), "2026-03-02T09:58:00Z", NOW)
        .await;
    cloud
        .wait_for(10, |o| {
            (responses(edge.clone())(o) == ["expired"]).then_some(())
        })
        .await;
    // expires_at <= issued_at: rejected with invalid_params.
    let inverted = CanonicalUuid::random().to_string();
    cloud
        .command_at(
            &inverted,
            "ping",
            json!({}),
            "2026-03-02T10:30:00Z",
            "2026-03-02T10:30:00Z",
        )
        .await;
    let r = cloud
        .wait_for(10, |o| o.on(&format!("cmd/res/{inverted}")).pop())
        .await;
    assert_eq!(data(&r)["status"], json!("rejected"));
    assert_eq!(data(&r)["detail"]["code"], json!("invalid_params"));

    // Unknown command name with a readable cmd_id: rejected unknown_command.
    let unknown = CanonicalUuid::random().to_string();
    cloud.command(&unknown, "format_disk", json!({})).await;
    let r = cloud
        .wait_for(10, |o| o.on(&format!("cmd/res/{unknown}")).pop())
        .await;
    assert_eq!(data(&r)["status"], json!("rejected"));
    assert_eq!(data(&r)["detail"]["code"], json!("unknown_command"));

    // A failing check: failed with self_test_failed and the alarm.
    rig.runtime
        .fail_tests(&[starkpel_core::mqtt::SelfTest::Peripheral]);
    let failing = CanonicalUuid::random().to_string();
    cloud
        .command(&failing, "run_self_test", json!({"tests": ["peripheral"]}))
        .await;
    let r = cloud
        .wait_for(10, |o| {
            o.on(&format!("cmd/res/{failing}"))
                .into_iter()
                .find(|s| data(s)["status"] == json!("failed"))
        })
        .await;
    assert_eq!(data(&r)["detail"]["code"], json!("self_test_failed"));
    cloud
        .wait_for(10, |o| {
            o.on("events")
                .into_iter()
                .find(|s| data(s)["code"] == json!("self_test_failed"))
        })
        .await;
    agent.shutdown().await.unwrap();

    // The idempotency record survives a restart: still not executed again.
    let agent = start_agent(config(broker, dir.path(), trust_for(&signer)), &rig).await;
    wait_until(10, || agent.status().connected, "reconnected").await;
    cloud.clear();
    cloud
        .command(&id, "run_self_test", json!({"tests": ["storage", "clock"]}))
        .await;
    cloud
        .wait_for(10, |o| {
            (responses(id.clone())(o) == ["succeeded"]).then_some(())
        })
        .await;
    assert_eq!(
        rig.runtime.self_test_runs(),
        2,
        "only the failing command ran since"
    );
    agent.shutdown().await.unwrap();
}

/// Schema of the data of each device-to-cloud topic; `None` for the cloud-to-device topics
/// the observer itself publishes on. Any other topic under the device prefix is a bug.
fn schema_for(topic: &str) -> Option<&'static str> {
    let suffix = topic.strip_prefix(&format!("{PREFIX}/")).unwrap();
    match suffix {
        "presence" => Some("presence"),
        "state/reported" => Some("shadow-reported"),
        "telemetry/metrics" => Some("telemetry-metrics"),
        "telemetry/latency" => Some("telemetry-latency"),
        "events" => Some("device-event"),
        s if s.starts_with("cmd/res/") => Some("command-response"),
        "state/desired" => None,
        s if s.starts_with("cmd/req/") => None,
        other => panic!("unexpected device topic {other}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_published_payload_conforms_to_the_json_schemas() {
    let broker = start_broker().await;
    let cloud = Observer::connect(broker, "cloud-schema").await;
    let dir = TempDir::new("schema");
    let signer = TestSigner::generate("test-key-1");
    let rig = rig(dir.path());
    rig.runtime
        .set_latency(Some(starkpel_core::mqtt::TelemetryLatency {
            window_start: Timestamp::parse("2026-03-02T09:59:50Z").unwrap(),
            window_s: 10,
            session_id: None,
            stages: Vec::new(),
            targets: starkpel_core::common::LatencyTargets::PROVISIONAL,
            runtime_target_met: None,
        }));
    let agent = start_agent(config(broker, dir.path(), trust_for(&signer)), &rig).await;
    wait_until(10, || agent.status().connected, "connected").await;
    cloud.publish_desired(desired_data(1, 1)).await;
    agent.telemetry_now().await.unwrap();
    agent
        .emit_event(DeviceEvent::Alarm {
            event_id: CanonicalUuid::random(),
            occurred_at: Timestamp::parse(NOW).unwrap(),
            code: AlarmCode::StorageLow,
            severity: Severity::Warning,
            state: RaisedCleared::Raised,
            message: "simulated".into(),
            session_id: None,
        })
        .await
        .unwrap();
    let id = CanonicalUuid::random().to_string();
    cloud
        .command(&id, "run_self_test", json!({"tests": ["runtime"]}))
        .await;
    cloud
        .wait_for(15, |o| {
            let topics: std::collections::BTreeSet<&str> = o
                .seen
                .lock()
                .unwrap()
                .iter()
                .filter_map(|s| schema_for(&s.topic))
                .collect();
            (topics.len() == 6).then_some(())
        })
        .await;
    let envelope = validator("mqtt-envelope");
    let mut validators = std::collections::HashMap::new();
    let seen = cloud.seen.lock().unwrap().clone();
    let mut checked = 0;
    for s in &seen {
        let Some(name) = schema_for(&s.topic) else {
            continue;
        };
        let doc = s.json();
        let errors = schema_errors(&envelope, &doc);
        assert!(errors.is_empty(), "{}: {errors:?}\n{doc}", s.topic);
        let v = validators.entry(name).or_insert_with(|| validator(name));
        let errors = schema_errors(v, &doc["data"]);
        assert!(errors.is_empty(), "{}: {errors:?}\n{doc}", s.topic);
        assert_eq!(doc["schema"], json!(format!("{name}/1")));
        checked += 1;
    }
    assert!(checked >= 6);
    agent.shutdown().await.unwrap();
}

fn alarm(message: &str) -> DeviceEvent {
    DeviceEvent::Alarm {
        event_id: CanonicalUuid::random(),
        occurred_at: Timestamp::parse(NOW).unwrap(),
        code: AlarmCode::StorageLow,
        severity: Severity::Info,
        state: RaisedCleared::Raised,
        message: message.into(),
        session_id: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queued_messages_are_resent_in_order_after_an_outage() {
    let broker = start_broker().await;
    let proxy = Proxy::start(broker).await;
    let cloud = Observer::connect(broker, "cloud-queue").await;
    let dir = TempDir::new("queue");
    let signer = TestSigner::generate("test-key-1");
    let rig = rig(dir.path());
    let agent = start_agent(config(proxy.port, dir.path(), trust_for(&signer)), &rig).await;
    wait_until(10, || agent.status().connected, "connected").await;

    proxy.cut();
    wait_until(10, || !agent.status().connected, "disconnected").await;
    for i in 0..20 {
        agent
            .emit_event(alarm(&format!("offline-{i:02}")))
            .await
            .unwrap();
    }
    agent.telemetry_now().await.unwrap();
    assert!(agent.status().queue_messages >= 21);

    // Restart while offline: the queue is on disk.
    agent.shutdown().await.unwrap();
    let agent = start_agent(config(proxy.port, dir.path(), trust_for(&signer)), &rig).await;
    assert!(agent.status().queue_messages >= 21);
    proxy.restore();
    wait_until(
        15,
        || agent.status().connected && agent.status().queue_messages == 0,
        "drained",
    )
    .await;

    let messages: Vec<String> = cloud
        .on("events")
        .iter()
        .map(|s| data(s)["message"].as_str().unwrap_or("").to_owned())
        .filter(|m| m.starts_with("offline-"))
        .collect();
    let expected: Vec<String> = (0..20).map(|i| format!("offline-{i:02}")).collect();
    // At-least-once: duplicates are allowed, order of first appearance is not negotiable.
    let mut first_seen: Vec<String> = Vec::new();
    for m in messages {
        if !first_seen.contains(&m) {
            first_seen.push(m);
        }
    }
    assert_eq!(first_seen, expected);
    assert!(!cloud.on("telemetry/metrics").is_empty());
    agent.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hostile_payloads_are_discarded_without_panicking() {
    let broker = start_broker().await;
    let cloud = Observer::connect(broker, "cloud-hostile").await;
    let dir = TempDir::new("hostile");
    let signer = TestSigner::generate("test-key-1");
    let rig = rig(dir.path());
    let agent = start_agent(config(broker, dir.path(), trust_for(&signer)), &rig).await;
    wait_until(10, || agent.status().connected, "connected").await;

    let cmd = format!("{PREFIX}/cmd/req/{}", CanonicalUuid::random());
    let foreign = serde_json::to_vec(&json!({
        "schema": "command-request/1",
        "tenant_id": "other-tenant",
        "device_id": DEVICE,
        "boot_id": "3c1f0b9a-6d2e-4f7a-9b8c-5d4e3f2a1b0c",
        "seq": 1,
        "ts": NOW,
        "data": {}
    }))
    .unwrap();
    let wrong_schema = cloud.envelope("telemetry-metrics/1", json!({}));
    // A complete, valid desired document addressed to another table on this table's topic.
    let mut other_device: Value =
        serde_json::from_slice(&cloud.envelope("shadow-desired/1", desired_data(9, 30))).unwrap();
    other_device["device_id"] = json!("table-99");
    let other_device = serde_json::to_vec(&other_device).unwrap();
    // A future major version of the desired schema: discarded, not interpreted.
    let future = cloud.envelope("shadow-desired/2", desired_data(10, 30));
    let hostile: Vec<(String, Vec<u8>)> = vec![
        (cmd.clone(), b"{not json".to_vec()),
        (cmd.clone(), vec![0xff, 0x00, 0xfe, 0x80]),
        (cmd.clone(), foreign),
        (cmd.clone(), wrong_schema),
        (cmd.clone(), b"[]".to_vec()),
        (cmd.clone(), vec![b' '; 70_000]),
        (format!("{PREFIX}/cmd/req/not-a-uuid"), b"{}".to_vec()),
        (
            format!("{PREFIX}/cmd/req/{}", CanonicalUuid::random()),
            b"{\"schema\":\"command-request/1\",\"data\":{\"cmd_id\":42}}".to_vec(),
        ),
        (
            format!("{PREFIX}/state/desired"),
            b"\xef\xbb\xbf{}".to_vec(),
        ),
        (
            format!("{PREFIX}/state/desired"),
            b"{\"schema\":\"shadow-desired/1\",\"tenant_id\":\"evil\"}".to_vec(),
        ),
        (format!("{PREFIX}/state/desired"), other_device),
        (format!("{PREFIX}/state/desired"), future),
        // Deleting the retained desired message is not an error.
        (format!("{PREFIX}/state/desired"), Vec::new()),
    ];
    for (topic, payload) in hostile {
        cloud.publish_raw(&topic, false, payload).await;
    }
    // Still alive and answering.
    let ping = CanonicalUuid::random().to_string();
    cloud.command(&ping, "ping", json!({})).await;
    cloud
        .wait_for(10, |o| o.on(&format!("cmd/res/{ping}")).pop())
        .await;
    // Every entry above is discarded and counted, except the retained deletion: twelve. The
    // ping was published after them on the same connection, so they have all been handled.
    wait_until(
        5,
        || agent.status().discarded_total >= 12,
        "discards counted",
    )
    .await;
    assert_eq!(agent.status().discarded_total, 12);
    assert!(agent.status().connected);
    // Nothing from another table, another tenant or a future schema was applied.
    assert_eq!(agent.status().desired_version_applied, 0);
    assert!(rig.runtime.applied().iter().all(|(_, t)| t.period_s != 30));
    agent.shutdown().await.unwrap();
}

fn event_messages(cloud: &Observer, prefix: &str) -> Vec<String> {
    cloud
        .on("events")
        .iter()
        .map(|s| data(s)["message"].as_str().unwrap_or("").to_owned())
        .filter(|m| m.starts_with(prefix))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn records_in_flight_at_a_cut_are_delivered_once_and_in_order() {
    let broker = start_broker().await;
    let proxy = Proxy::start(broker).await;
    let cloud = Observer::connect(broker, "cloud-inflight").await;
    let dir = TempDir::new("inflight");
    let signer = TestSigner::generate("test-key-1");
    let rig = rig(dir.path());
    let agent = start_agent(config(proxy.port, dir.path(), trust_for(&signer)), &rig).await;
    wait_until(
        10,
        || agent.status().connected && agent.status().queue_messages == 0,
        "connected and drained",
    )
    .await;

    // The link dies silently: the agent keeps writing, nothing arrives, no PUBACK comes back.
    proxy.blackhole();
    for i in 0..10 {
        agent
            .emit_event(alarm(&format!("inflight-{i:02}")))
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    // Sent (in flight) but not acknowledged: still in the queue.
    assert!(agent.status().connected);
    assert!(agent.status().queue_messages >= 10);
    assert!(event_messages(&cloud, "inflight-").is_empty());

    proxy.cut();
    wait_until(10, || !agent.status().connected, "disconnected").await;
    proxy.restore();
    wait_until(
        15,
        || agent.status().connected && agent.status().queue_messages == 0,
        "drained after the cut",
    )
    .await;
    let expected: Vec<String> = (0..10).map(|i| format!("inflight-{i:02}")).collect();
    let got = cloud
        .wait_for(10, |o| {
            let got = event_messages(o, "inflight-");
            (got.len() >= expected.len()).then_some(got)
        })
        .await;
    // The first copies were lost with the link: exactly once here, in creation order.
    assert_eq!(got, expected);
    agent.shutdown().await.unwrap();
}

/// A telemetry source that can hold `health()` (to stand for an integration that is slow
/// to answer) and override the peripheral link state.
struct Gated {
    inner: Arc<SimRuntime>,
    closed: Mutex<bool>,
    opened: Condvar,
    entered: AtomicBool,
    peripheral_lost: AtomicBool,
}

impl Gated {
    fn new(inner: Arc<SimRuntime>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            closed: Mutex::new(false),
            opened: Condvar::new(),
            entered: AtomicBool::new(false),
            peripheral_lost: AtomicBool::new(false),
        })
    }

    fn close(&self) {
        self.entered.store(false, Ordering::SeqCst);
        *self.closed.lock().unwrap() = true;
    }

    fn open(&self) {
        *self.closed.lock().unwrap() = false;
        self.opened.notify_all();
    }
}

impl TelemetrySource for Gated {
    fn health(&self) -> HealthSnapshot {
        self.entered.store(true, Ordering::SeqCst);
        let mut closed = self.closed.lock().unwrap();
        while *closed {
            closed = self.opened.wait(closed).unwrap();
        }
        drop(closed);
        let mut health = self.inner.health();
        if self.peripheral_lost.load(Ordering::SeqCst) {
            health.reported_peripheral.connected = false;
            health.reported_peripheral.stop_asserted = true;
        }
        health
    }

    fn latency(&self) -> Option<TelemetryLatency> {
        self.inner.latency()
    }
}

async fn start_gated(
    port: u16,
    data: &std::path::Path,
    rig: &Rig,
    gated: &Arc<Gated>,
) -> AgentHandle {
    let signer = TestSigner::generate("test-key-1");
    let integrations = Integrations {
        applier: rig.runtime.clone(),
        telemetry: gated.clone(),
        commands: rig.runtime.clone(),
        sessions: Arc::new(DirSessionSource::new(rig.sessions_dir.clone())),
        installer: rig.installer.clone(),
        wall_clock: rig.clock.clone(),
    };
    agent::start(config(port, data, trust_for(&signer)), integrations)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reported_follows_runtime_and_peripheral_changes() {
    let broker = start_broker().await;
    let cloud = Observer::connect(broker, "cloud-health").await;
    let dir = TempDir::new("health");
    let rig = rig(dir.path());
    let gated = Gated::new(rig.runtime.clone());
    let agent = start_gated(broker, dir.path(), &rig, &gated).await;
    wait_until(10, || agent.status().connected, "connected").await;
    cloud.wait_for(10, |o| o.on("state/reported").pop()).await;

    // The runtime starts a session: reported shows it without any other change.
    rig.runtime.set_session(Some((
        SessionId::parse(&CanonicalUuid::random().to_string()).unwrap(),
        None,
    )));
    agent.telemetry_now().await.unwrap();
    cloud
        .wait_for(5, |o| {
            o.on("state/reported")
                .into_iter()
                .find(|s| data(s)["runtime"]["state"] == json!("session_active"))
        })
        .await;

    // The peripheral link is lost: reported follows.
    gated.peripheral_lost.store(true, Ordering::SeqCst);
    agent.telemetry_now().await.unwrap();
    let r = cloud
        .wait_for(5, |o| {
            o.on("state/reported")
                .into_iter()
                .map(|s| data(&s))
                .find(|d| d["peripheral"]["connected"] == json!(false))
        })
        .await;
    assert_eq!(r["peripheral"]["stop_asserted"], json!(true));

    // Nothing changes: no new publication on the next ticks.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = agent.status().reported_published;
    agent.telemetry_now().await.unwrap();
    agent.telemetry_now().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(agent.status().reported_published, before);
    agent.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn emit_event_nowait_does_not_wait_for_a_busy_agent() {
    let broker = start_broker().await;
    let cloud = Observer::connect(broker, "cloud-nowait").await;
    let dir = TempDir::new("nowait");
    let rig = rig(dir.path());
    let gated = Gated::new(rig.runtime.clone());
    let agent = Arc::new(start_gated(broker, dir.path(), &rig, &gated).await);
    wait_until(10, || agent.status().connected, "connected").await;

    // The agent loop is stuck in an integration call.
    gated.close();
    let busy = {
        let agent = Arc::clone(&agent);
        tokio::spawn(async move { agent.telemetry_now().await })
    };
    wait_until(
        5,
        || gated.entered.load(Ordering::SeqCst),
        "agent inside health()",
    )
    .await;

    let started = std::time::Instant::now();
    agent.emit_event_nowait(alarm("nowait-1")).unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(50),
        "emit_event_nowait waited {:?}",
        started.elapsed()
    );
    // The awaited form does wait for the loop (why the real-time loop must not use it).
    let waited = tokio::time::timeout(
        Duration::from_millis(300),
        agent.emit_event(alarm("awaited-2")),
    )
    .await;
    assert!(
        waited.is_err(),
        "emit_event returned while the agent was busy"
    );

    gated.open();
    busy.await.unwrap().unwrap();
    let got = cloud
        .wait_for(10, |o| {
            let got: Vec<String> = o
                .on("events")
                .iter()
                .map(|s| data(s)["message"].as_str().unwrap_or("").to_owned())
                .filter(|m| m == "nowait-1" || m == "awaited-2")
                .collect();
            (got.len() >= 2).then_some(got)
        })
        .await;
    assert_eq!(got, vec!["nowait-1".to_owned(), "awaited-2".to_owned()]);

    let agent = Arc::try_unwrap(agent).expect("no other handle left");
    agent.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_permit_query_raises_no_alarm_but_start_does() {
    let broker = start_broker().await;
    let cloud = Observer::connect(broker, "cloud-permit").await;
    let dir = TempDir::new("permit");
    let signer = TestSigner::generate("test-key-1");
    let rig = rig(dir.path());
    let agent = start_agent(config(broker, dir.path(), trust_for(&signer)), &rig).await;
    wait_until(10, || agent.status().connected, "connected").await;
    let case = CaseRef {
        case_id: CaseId::parse("0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f").unwrap(),
        case_version: 1,
        manifest_sha256: Sha256Hex::of(b"manifest"),
    };
    let denied = |o: &Observer| {
        o.on("events")
            .into_iter()
            .map(|s| data(&s))
            .filter(|d| d["code"] == json!("session_denied"))
            .collect::<Vec<_>>()
    };
    // The console asks repeatedly which cases can be rehearsed: no alarm, no queue growth.
    for _ in 0..20 {
        let verdict = agent.session_permit(case).await.unwrap();
        assert!(
            matches!(verdict, Err(SessionDenial::NoTicketForCase)),
            "{verdict:?}"
        );
    }
    agent.telemetry_now().await.unwrap();
    wait_until(10, || agent.status().queue_messages == 0, "drained").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(denied(&cloud).is_empty());

    // Starting a session is refused: one alarm.
    let user = UserId::new("user-1").unwrap();
    let verdict = agent.authorize_session(case, user).await.unwrap();
    assert!(
        matches!(verdict, Err(SessionDenial::NoTicketForCase)),
        "{verdict:?}"
    );
    let alarms = cloud
        .wait_for(10, |o| {
            let d = denied(o);
            (!d.is_empty()).then_some(d)
        })
        .await;
    assert_eq!(alarms.len(), 1);
    agent.shutdown().await.unwrap();
}
