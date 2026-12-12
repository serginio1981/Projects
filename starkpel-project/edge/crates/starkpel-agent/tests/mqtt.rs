//! MQTT integration against an embedded rumqttd broker (ephemeral port).

mod common;

use std::time::Duration;

use common::*;
use serde_json::{json, Value};
use starkpel_core::common::{RaisedCleared, Severity};
use starkpel_core::ids::CanonicalUuid;
use starkpel_core::mqtt::{AlarmCode, DeviceEvent};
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
    wait_until(10, || agent.status().connected && agent.status().reconnects_total == 1, "reconnect").await;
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
    assert_eq!(data(&last)["detail"]["result"]["tests"]["clock"], json!("pass"));

    // Ping: immediate succeeded without accepted.
    let ping = CanonicalUuid::random().to_string();
    cloud.command(&ping, "ping", json!({})).await;
    cloud
        .wait_for(10, |o| (responses(ping.clone())(o) == ["succeeded"]).then_some(()))
        .await;

    // Expired: the table clock is past expires_at.
    rig.clock
        .set(&Timestamp::parse("2026-03-02T12:00:00Z").unwrap());
    let late = CanonicalUuid::random().to_string();
    cloud.command(&late, "ping", json!({})).await;
    cloud
        .wait_for(10, |o| (responses(late.clone())(o) == ["expired"]).then_some(()))
        .await;
    rig.clock.set(&Timestamp::parse(NOW).unwrap());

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
        .wait_for(10, |o| (responses(id.clone())(o) == ["succeeded"]).then_some(()))
        .await;
    assert_eq!(rig.runtime.self_test_runs(), 2, "only the failing command ran since");
    agent.shutdown().await.unwrap();
}

/// Schema of the data of each device-to-cloud topic.
fn schema_for(topic: &str) -> &'static str {
    let suffix = topic.strip_prefix(&format!("{PREFIX}/")).unwrap();
    match suffix {
        "presence" => "presence",
        "state/reported" => "shadow-reported",
        "telemetry/metrics" => "telemetry-metrics",
        "telemetry/latency" => "telemetry-latency",
        "events" => "device-event",
        s if s.starts_with("cmd/res/") => "command-response",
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
    rig.runtime.set_latency(Some(starkpel_core::mqtt::TelemetryLatency {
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
    cloud.command(&id, "run_self_test", json!({"tests": ["runtime"]})).await;
    cloud
        .wait_for(15, |o| {
            let topics: std::collections::BTreeSet<&str> = o
                .seen
                .lock()
                .unwrap()
                .iter()
                .map(|s| schema_for(&s.topic))
                .collect::<Vec<_>>()
                .into_iter()
                .collect();
            (topics.len() == 6).then_some(())
        })
        .await;
    let envelope = validator("mqtt-envelope");
    let mut validators = std::collections::HashMap::new();
    let seen = cloud.seen.lock().unwrap().clone();
    let mut checked = 0;
    for s in seen.iter().filter(|s| !s.topic.ends_with("state/desired")) {
        let doc = s.json();
        let errors = schema_errors(&envelope, &doc);
        assert!(errors.is_empty(), "{}: {errors:?}\n{doc}", s.topic);
        let name = schema_for(&s.topic);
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
        agent.emit_event(alarm(&format!("offline-{i:02}"))).await.unwrap();
    }
    agent.telemetry_now().await.unwrap();
    assert!(agent.status().queue_messages >= 21);

    // Restart while offline: the queue is on disk.
    agent.shutdown().await.unwrap();
    let agent = start_agent(config(proxy.port, dir.path(), trust_for(&signer)), &rig).await;
    assert!(agent.status().queue_messages >= 21);
    proxy.restore();
    wait_until(15, || agent.status().connected && agent.status().queue_messages == 0, "drained").await;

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
    let hostile: Vec<(String, Vec<u8>)> = vec![
        (cmd.clone(), b"{not json".to_vec()),
        (cmd.clone(), vec![0xff, 0x00, 0xfe, 0x80]),
        (cmd.clone(), foreign),
        (cmd.clone(), wrong_schema),
        (cmd.clone(), b"[]".to_vec()),
        (cmd.clone(), vec![b' '; 70_000]),
        (format!("{PREFIX}/cmd/req/not-a-uuid"), b"{}".to_vec()),
        (format!("{PREFIX}/cmd/req/{}", CanonicalUuid::random()), b"{\"schema\":\"command-request/1\",\"data\":{\"cmd_id\":42}}".to_vec()),
        (format!("{PREFIX}/state/desired"), b"\xef\xbb\xbf{}".to_vec()),
        (format!("{PREFIX}/state/desired"), b"{\"schema\":\"shadow-desired/1\",\"tenant_id\":\"evil\"}".to_vec()),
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
    wait_until(5, || agent.status().discarded_total >= 5, "discards counted").await;
    assert!(agent.status().connected);
    agent.shutdown().await.unwrap();
}
