//! Session-log upload with retries, `collect_diagnostics`, and `start_ota` end to end (signed
//! manifest over MQTT, artifact over HTTP, simulated installer), against the embedded broker
//! and the local HTTP test server.

mod common;

use std::time::Duration;

use common::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use starkpel_agent::config::HttpConfig;
use starkpel_agent::ota::Installer;
use starkpel_core::common::CaseRef;
use starkpel_core::crypto::Sha256Hex;
use starkpel_core::ids::{CanonicalUuid, CaseId, SessionId};
use starkpel_core::mqtt::OtaState;
use starkpel_scene::test_support::TestSigner;

fn http_config(server: &HttpServer) -> HttpConfig {
    let mut config = HttpConfig::new(server.base.clone());
    config.allow_http = true;
    config.request_timeout = Duration::from_secs(10);
    config
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_log_is_marked_uploaded_only_after_a_successful_put() {
    let broker = start_broker().await;
    let server = HttpServer::start().await;
    server.state.lock().unwrap().fail_puts = usize::MAX;
    let cloud = Observer::connect(broker, "cloud-upload").await;
    let dir = TempDir::new("upload");
    let signer = TestSigner::generate("test-key-1");
    let rig = rig(dir.path());
    let session = CanonicalUuid::random().to_string();
    let log = rig.sessions_dir.join(format!("{session}.jsonl"));
    let body =
        b"{\"seq\":0,\"kind\":\"session_start\"}\n{\"seq\":1,\"kind\":\"session_end\"}\n".to_vec();
    std::fs::write(&log, &body).unwrap();
    let marker = rig.sessions_dir.join(format!("{session}.uploaded"));

    let mut config = config(broker, dir.path(), trust_for(&signer));
    config.http = Some(http_config(&server));
    config.session_upload_interval = Duration::from_millis(100);
    let agent = start_agent(config, &rig).await;
    let route = format!("/device/sessions/{session}/log");
    let puts = |server: &HttpServer| {
        server
            .requests()
            .into_iter()
            .filter(|r| r.method == "PUT" && r.path == route)
            .collect::<Vec<_>>()
    };

    // The server fails: retried, never marked.
    wait_until(10, || puts(&server).len() >= 3, "retries").await;
    assert!(!marker.exists());
    assert_eq!(agent.status().sessions_uploaded, 0);
    cloud
        .wait_for(10, |o| {
            o.on("state/reported")
                .into_iter()
                .find(|s| s.json()["data"]["storage"]["pending_session_logs"] == json!(1))
        })
        .await;

    // The server recovers: uploaded once, marked, and not sent again.
    server.state.lock().unwrap().fail_puts = 0;
    wait_until(10, || agent.status().sessions_uploaded == 1, "upload").await;
    assert!(marker.exists());
    assert!(log.exists(), "the agent never deletes a session log");
    let sent = puts(&server);
    let last = sent.last().unwrap();
    assert_eq!(last.body, body);
    assert_eq!(
        last.headers.get("x-content-sha256").unwrap(),
        &hex::encode(Sha256::digest(&body))
    );
    let count = sent.len();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(puts(&server).len(), count);
    cloud
        .wait_for(10, |o| {
            o.on("state/reported")
                .into_iter()
                .find(|s| s.json()["data"]["storage"]["pending_session_logs"] == json!(0))
        })
        .await;
    agent.shutdown().await.unwrap();
}

const ARTIFACT: &[u8] = b"simulated starkpel-edge release 0.2.0";

fn manifest(version: &str, artifact: &[u8], url: &str) -> Value {
    json!({
        "ota_format": 1,
        "release_id": "5d1c3f6e-9a8b-4c2d-8e7f-0a1b2c3d4e5f",
        "component": "starkpel-edge",
        "channel": "stable",
        "version": version,
        "target": "x86_64-unknown-linux-gnu",
        "artifacts": [{
            "name": "starkpel-edge.bin",
            "url": url,
            "size_bytes": artifact.len(),
            "sha256": Sha256Hex::of(artifact).to_hex()
        }],
        "min_current_version": null,
        "allow_downgrade": false,
        "issued_at": "2026-03-01T00:00:00Z",
        "not_after": "2026-04-01T00:00:00Z"
    })
}

async fn final_response(cloud: &Observer, cmd: &str) -> Value {
    cloud
        .wait_for(15, |o| {
            o.on(&format!("cmd/res/{cmd}"))
                .into_iter()
                .map(|s| s.json()["data"].clone())
                .find(|d| d["status"] != json!("accepted"))
        })
        .await
}

fn statuses(cloud: &Observer, cmd: &str) -> Vec<String> {
    cloud
        .on(&format!("cmd/res/{cmd}"))
        .iter()
        .map(|s| s.json()["data"]["status"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_ota_installs_a_signed_release_and_refuses_unsafe_ones() {
    let broker = start_broker().await;
    let server = HttpServer::start().await;
    server.put_file("/releases/starkpel-edge.bin", ARTIFACT.to_vec());
    server.put_file(
        "/releases/tampered.bin",
        b"simulated starkpel-edge release 0.2.1".to_vec(),
    );
    let url = format!("{}/releases/starkpel-edge.bin", server.base);
    let tampered_url = format!("{}/releases/tampered.bin", server.base);
    let cloud = Observer::connect(broker, "cloud-ota").await;
    let dir = TempDir::new("ota");
    let signer = TestSigner::generate("test-key-1");
    let rig = rig(dir.path());
    let mut config = config(broker, dir.path(), trust_for(&signer));
    config.http = Some(http_config(&server));
    config.ota_allow_http = true;
    let agent = start_agent(config, &rig).await;
    wait_until(10, || agent.status().connected, "connected").await;

    // A session is active: rejected before `accepted`, nothing downloaded.
    let case = CaseRef {
        case_id: CaseId::parse("0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f").unwrap(),
        case_version: 1,
        manifest_sha256: Sha256Hex::of(b"manifest"),
    };
    rig.runtime.set_session(Some((
        SessionId::parse(&CanonicalUuid::random().to_string()).unwrap(),
        Some(case),
    )));
    let busy = CanonicalUuid::random().to_string();
    let envelope = seal(&signer, &manifest("0.2.0", ARTIFACT, &url));
    cloud
        .command(&busy, "start_ota", json!({"manifest": envelope}))
        .await;
    let r = final_response(&cloud, &busy).await;
    assert_eq!(r["status"], json!("rejected"));
    assert_eq!(r["detail"]["code"], json!("session_active"));
    assert_eq!(statuses(&cloud, &busy), vec!["rejected"]);
    rig.runtime.set_session(None);

    // Signed by a key the table does not know: unknown_key.
    let stranger = TestSigner::generate("other-key");
    let foreign = CanonicalUuid::random().to_string();
    cloud
        .command(
            &foreign,
            "start_ota",
            json!({"manifest": seal(&stranger, &manifest("0.2.0", ARTIFACT, &url))}),
        )
        .await;
    let r = final_response(&cloud, &foreign).await;
    assert_eq!(r["detail"]["code"], json!("unknown_key"));

    // The artifact served does not match the signed hash: failed, version unchanged.
    let bad = CanonicalUuid::random().to_string();
    cloud
        .command(
            &bad,
            "start_ota",
            json!({"manifest": seal(&signer, &manifest("0.2.0", ARTIFACT, &tampered_url))}),
        )
        .await;
    let r = final_response(&cloud, &bad).await;
    assert_eq!(r["status"], json!("failed"), "{r}");
    assert_eq!(r["detail"]["code"], json!("hash_mismatch"));
    assert_eq!(statuses(&cloud, &bad), vec!["accepted", "failed"]);
    cloud
        .wait_for(10, |o| {
            o.on("events")
                .into_iter()
                .find(|s| s.json()["data"]["code"] == json!("ota_failed"))
        })
        .await;

    // Happy path: accepted, then succeeded with the new version, reported idle.
    let good = CanonicalUuid::random().to_string();
    cloud
        .command(&good, "start_ota", json!({"manifest": envelope}))
        .await;
    let r = final_response(&cloud, &good).await;
    assert_eq!(r["status"], json!("succeeded"), "{r}");
    assert_eq!(r["detail"]["result"]["version"], json!("0.2.0"));
    assert_eq!(statuses(&cloud, &good), vec!["accepted", "succeeded"]);
    cloud
        .wait_for(10, |o| {
            o.on("state/reported").into_iter().find(|s| {
                let sw = &s.json()["data"]["software"];
                sw["version"] == json!("0.2.0") && sw["ota_state"] == json!("idle")
            })
        })
        .await;

    // The same release again is not an upgrade any more.
    let again = CanonicalUuid::random().to_string();
    cloud
        .command(&again, "start_ota", json!({"manifest": envelope}))
        .await;
    let r = final_response(&cloud, &again).await;
    assert_eq!(r["detail"]["code"], json!("downgrade_not_allowed"));
    agent.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn collect_diagnostics_uploads_the_archive_and_reports_its_hash() {
    let broker = start_broker().await;
    let server = HttpServer::start().await;
    let cloud = Observer::connect(broker, "cloud-diagnostics").await;
    let dir = TempDir::new("diagnostics");
    let signer = TestSigner::generate("test-key-1");
    let rig = rig(dir.path());
    let mut config = config(broker, dir.path(), trust_for(&signer));
    config.http = Some(http_config(&server));
    let agent = start_agent(config, &rig).await;
    wait_until(10, || agent.status().connected, "connected").await;

    // Built by the CommandHandler, uploaded once, answered with the hash of what was sent.
    let ok = CanonicalUuid::random().to_string();
    cloud
        .command(
            &ok,
            "collect_diagnostics",
            json!({"include_logs": false, "max_bytes": 4096}),
        )
        .await;
    let r = final_response(&cloud, &ok).await;
    assert_eq!(r["status"], json!("succeeded"), "{r}");
    assert_eq!(statuses(&cloud, &ok), vec!["accepted", "succeeded"]);
    let route = format!("/device/diagnostics/{ok}");
    let sent: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|req| req.method == "PUT" && req.path == route)
        .collect();
    assert_eq!(sent.len(), 1);
    let archive = &sent[0].body;
    assert!(!archive.is_empty() && archive.len() <= 4096);
    let sha = hex::encode(Sha256::digest(archive));
    assert_eq!(r["detail"]["result"]["archive_sha256"], json!(sha));
    assert_eq!(r["detail"]["result"]["size_bytes"], json!(archive.len()));
    assert_eq!(sent[0].headers.get("x-content-sha256").unwrap(), &sha);
    assert_eq!(rig.runtime.diagnostics_runs(), 1);

    // The control plane refuses the upload: failed, not succeeded.
    server.state.lock().unwrap().fail_puts = usize::MAX;
    let refused = CanonicalUuid::random().to_string();
    cloud
        .command(
            &refused,
            "collect_diagnostics",
            json!({"include_logs": true, "max_bytes": 4096}),
        )
        .await;
    let r = final_response(&cloud, &refused).await;
    assert_eq!(r["status"], json!("failed"), "{r}");
    assert_eq!(r["detail"]["code"], json!("internal_error"));
    assert_eq!(statuses(&cloud, &refused), vec!["accepted", "failed"]);

    // Below the contract minimum: rejected before anything is built.
    let small = CanonicalUuid::random().to_string();
    cloud
        .command(
            &small,
            "collect_diagnostics",
            json!({"include_logs": false, "max_bytes": 10}),
        )
        .await;
    let r = final_response(&cloud, &small).await;
    assert_eq!(r["status"], json!("rejected"), "{r}");
    assert_eq!(r["detail"]["code"], json!("invalid_params"));
    assert_eq!(rig.runtime.diagnostics_runs(), 2);
    agent.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn staged_update_waits_for_a_session_that_started_after_acceptance() {
    let broker = start_broker().await;
    let server = HttpServer::start().await;
    // The artifact is answered only once released, so a session can start while the update
    // is downloading (after `accepted`).
    server.put_file("/releases/held.bin", ARTIFACT.to_vec());
    let hold = Hold::default();
    server
        .state
        .lock()
        .unwrap()
        .holds
        .insert("/releases/held.bin".into(), hold.clone());
    let url = format!("{}/releases/held.bin", server.base);
    let cloud = Observer::connect(broker, "cloud-ota-held").await;
    let dir = TempDir::new("ota-held");
    let signer = TestSigner::generate("test-key-1");
    let rig = rig(dir.path());
    let mut config = config(broker, dir.path(), trust_for(&signer));
    config.http = Some(http_config(&server));
    config.ota_allow_http = true;
    let agent = start_agent(config, &rig).await;
    wait_until(10, || agent.status().connected, "connected").await;

    let cmd = CanonicalUuid::random().to_string();
    cloud
        .command(
            &cmd,
            "start_ota",
            json!({"manifest": seal(&signer, &manifest("0.2.0", ARTIFACT, &url))}),
        )
        .await;
    wait_until(10, || hold.entered(), "download started").await;
    cloud
        .wait_for(10, |o| o.on(&format!("cmd/res/{cmd}")).pop())
        .await;
    assert_eq!(
        statuses(&cloud, &cmd),
        vec!["accepted"],
        "{:?}",
        cloud
            .on(&format!("cmd/res/{cmd}"))
            .iter()
            .map(|s| s.json()["data"].clone())
            .collect::<Vec<_>>()
    );

    // A session starts while the update downloads.
    rig.runtime.set_session(Some((
        SessionId::parse(&CanonicalUuid::random().to_string()).unwrap(),
        None,
    )));
    hold.release();
    wait_until(
        10,
        || agent.status().ota_state == OtaState::Staged,
        "staged",
    )
    .await;
    // Telemetry ticks and the passing of time do not install it during the session (RNF-47).
    agent.telemetry_now().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    agent.telemetry_now().await.unwrap();
    assert_eq!(agent.status().ota_state, OtaState::Staged);
    assert_eq!(rig.installer.installed_version().to_string(), "0.1.0");
    assert_eq!(statuses(&cloud, &cmd), vec!["accepted"]);

    // The session ends: installed and confirmed.
    rig.runtime.set_session(None);
    agent.session_ended().await.unwrap();
    let r = final_response(&cloud, &cmd).await;
    assert_eq!(r["status"], json!("succeeded"), "{r}");
    assert_eq!(r["detail"]["result"]["version"], json!("0.2.0"));
    assert_eq!(rig.installer.installed_version().to_string(), "0.2.0");
    agent.shutdown().await.unwrap();
}
