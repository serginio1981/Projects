//! Case synchronisation against a local HTTP test server (127.0.0.1, ephemeral port): valid
//! case, tampered blob, resume after a cut, removal of undesired cases, and the same flow
//! driven by the desired shadow and the `sync_cases` command through the embedded broker.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use serde_json::{json, Value};
use starkpel_agent::casesync::{CaseEvent, CaseSyncer, PassSummary};
use starkpel_agent::config::{build_http_client, HttpConfig};
use starkpel_core::common::CaseRef;
use starkpel_core::crypto::Sha256Hex;
use starkpel_core::ids::{CanonicalUuid, CaseId};
use starkpel_core::mqtt::{CaseSyncError, SyncState};
use starkpel_scene::test_support::{BundleBuilder, TestSigner};
use tokio::sync::mpsc;

const KEY_ID: &str = "test-key-1";

/// A signed phantom bundle as the files the server publishes.
struct Published {
    case: CaseRef,
    manifest: Vec<u8>,
    sig: Vec<u8>,
    blobs: BTreeMap<String, Vec<u8>>,
}

fn phantom(signer: &TestSigner, case_version: u32) -> Published {
    phantom_case(signer, "0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f", case_version)
}

fn phantom_case(signer: &TestSigner, case_id: &str, case_version: u32) -> Published {
    let mut builder = BundleBuilder::phantom(KEY_ID);
    builder.manifest["case_id"] = json!(case_id);
    builder.manifest["case_version"] = json!(case_version);
    let manifest = builder.manifest_bytes();
    let sig = signer.sign(&manifest).to_vec();
    let case = CaseRef {
        case_id: CaseId::parse(builder.manifest["case_id"].as_str().unwrap()).unwrap(),
        case_version,
        manifest_sha256: Sha256Hex::of(&manifest),
    };
    Published {
        case,
        manifest,
        sig,
        blobs: builder.blobs,
    }
}

fn base_route(case: &CaseRef) -> String {
    format!("/device/bundles/{}", case.manifest_sha256.to_hex())
}

fn serve(server: &HttpServer, bundle: &Published) {
    let base = base_route(&bundle.case);
    server.put_file(&format!("{base}/manifest.json"), bundle.manifest.clone());
    server.put_file(&format!("{base}/manifest.sig"), bundle.sig.clone());
    for (name, bytes) in &bundle.blobs {
        server.put_file(&format!("{base}/blobs/{name}.bin"), bytes.clone());
    }
}

fn http_config(server: &HttpServer) -> HttpConfig {
    let mut config = HttpConfig::new(server.base.clone());
    config.allow_http = true;
    config.request_timeout = Duration::from_secs(10);
    config
}

fn syncer(server: &HttpServer, dir: &TempDir, signer: &TestSigner) -> Arc<CaseSyncer> {
    let config = http_config(server);
    let client = build_http_client(&config).unwrap();
    Arc::new(CaseSyncer::new(
        client,
        config,
        &dir.path().join("cases"),
        trust_for(signer),
    ))
}

async fn pass(
    syncer: &Arc<CaseSyncer>,
    desired: Vec<CaseRef>,
    in_use: Option<CaseRef>,
) -> (PassSummary, Vec<CaseEvent>) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let summary = Arc::clone(syncer)
        .run_pass(desired, in_use, false, tx)
        .await;
    let mut events = Vec::new();
    while let Ok(e) = rx.try_recv() {
        events.push(e);
    }
    (summary, events)
}

fn states(events: &[CaseEvent]) -> Vec<SyncState> {
    events
        .iter()
        .filter_map(|e| match e {
            CaseEvent::State(s) => Some(s.sync_state),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn valid_case_is_downloaded_verified_and_stored() {
    let server = HttpServer::start().await;
    let signer = TestSigner::generate(KEY_ID);
    let bundle = phantom(&signer, 1);
    serve(&server, &bundle);
    let dir = TempDir::new("cs-valid");
    let syncer = syncer(&server, &dir, &signer);

    let (summary, events) = pass(&syncer, vec![bundle.case], None).await;
    assert_eq!(summary.synced, 1, "{events:?}");
    assert_eq!(summary.failed, 0);
    let s = states(&events);
    assert_eq!(s.first(), Some(&SyncState::Downloading));
    assert!(s.contains(&SyncState::Verifying));
    assert_eq!(s.last(), Some(&SyncState::Synced));
    let store = syncer.open_store().unwrap();
    assert!(store.contains(&bundle.case.manifest_sha256));
    // The loaded case is the one asked for.
    let data = store.get(&bundle.case.manifest_sha256).unwrap();
    assert_eq!(data.manifest_sha256(), bundle.case.manifest_sha256);
    // The staging area is cleaned up.
    let downloads = dir.path().join("cases/downloads");
    assert_eq!(
        std::fs::read_dir(&downloads)
            .map(|d| d.count())
            .unwrap_or(0),
        0
    );

    // A second pass does not download again.
    let before = server.requests().len();
    let (summary, events) = pass(&syncer, vec![bundle.case], None).await;
    assert_eq!(summary.synced, 1);
    assert_eq!(states(&events), vec![SyncState::Synced]);
    assert_eq!(server.requests().len(), before);
}

#[tokio::test]
async fn tampered_blob_never_enters_the_store_and_is_reported_failed() {
    let server = HttpServer::start().await;
    let signer = TestSigner::generate(KEY_ID);
    let mut bundle = phantom(&signer, 1);
    // One bit flipped in one blob, same length: only the SHA-256 can tell.
    let (name, bytes) = bundle.blobs.iter_mut().next().unwrap();
    bytes[0] ^= 0x01;
    let name = name.clone();
    serve(&server, &bundle);
    let dir = TempDir::new("cs-tampered");
    let syncer = syncer(&server, &dir, &signer);

    let (summary, events) = pass(&syncer, vec![bundle.case], None).await;
    assert_eq!(summary.synced, 0);
    assert_eq!(summary.failed, 1);
    assert_eq!(summary.first_error, Some(CaseSyncError::HashMismatch));
    let failed = events
        .iter()
        .find_map(|e| match e {
            CaseEvent::Failed { failure, .. } => Some(failure.clone()),
            _ => None,
        })
        .unwrap();
    assert!(failure_is_verification(&failed), "{failed:?}");
    assert!(failed.message.contains(&name) || !failed.message.is_empty());
    let last = events
        .iter()
        .rev()
        .find_map(|e| match e {
            CaseEvent::State(s) => Some(*s),
            _ => None,
        })
        .unwrap();
    assert_eq!(last.sync_state, SyncState::Failed);
    assert_eq!(last.error, Some(CaseSyncError::HashMismatch));
    assert!(!syncer
        .open_store()
        .unwrap()
        .contains(&bundle.case.manifest_sha256));
    // The rejected download is deleted, not kept for a resume.
    assert!(!dir
        .path()
        .join("cases/downloads")
        .join(bundle.case.manifest_sha256.to_hex())
        .exists());
}

fn failure_is_verification(f: &starkpel_agent::casesync::CaseFailure) -> bool {
    f.verification && f.code == CaseSyncError::HashMismatch
}

#[tokio::test]
async fn unsigned_or_unexpected_manifest_stops_before_any_blob() {
    let server = HttpServer::start().await;
    let signer = TestSigner::generate(KEY_ID);
    let stranger = TestSigner::generate(KEY_ID);
    let mut bundle = phantom(&signer, 1);
    // Signed with another key that uses the same key id: signature_invalid.
    bundle.sig = stranger.sign(&bundle.manifest).to_vec();
    serve(&server, &bundle);
    let dir = TempDir::new("cs-badsig");
    let syncer = syncer(&server, &dir, &signer);
    let (summary, _) = pass(&syncer, vec![bundle.case], None).await;
    assert_eq!(summary.first_error, Some(CaseSyncError::SignatureInvalid));
    assert!(
        server
            .requests()
            .iter()
            .all(|r| !r.path.contains("/blobs/")),
        "no blob is fetched for a manifest that does not verify"
    );

    // A desired hash that is not the hash of the served manifest.
    let good = phantom(&signer, 2);
    let mut wrong = good.case;
    wrong.manifest_sha256 = Sha256Hex::of(b"some other manifest");
    let route = base_route(&wrong);
    server.put_file(&format!("{route}/manifest.json"), good.manifest.clone());
    server.put_file(&format!("{route}/manifest.sig"), good.sig.clone());
    let (summary, _) = pass(&syncer, vec![wrong], None).await;
    assert_eq!(summary.failed, 1);
    assert_eq!(summary.first_error, Some(CaseSyncError::HashMismatch));
    assert!(!syncer
        .open_store()
        .unwrap()
        .contains(&wrong.manifest_sha256));
}

#[tokio::test]
async fn interrupted_download_resumes_with_a_range_request() {
    let server = HttpServer::start().await;
    let signer = TestSigner::generate(KEY_ID);
    let bundle = phantom(&signer, 1);
    serve(&server, &bundle);
    // The largest blob is cut halfway through on the first request.
    let (name, bytes) = bundle.blobs.iter().max_by_key(|(_, b)| b.len()).unwrap();
    let blob_route = format!("{}/blobs/{name}.bin", base_route(&bundle.case));
    let half = bytes.len() / 2;
    assert!(half > 0);
    server
        .state
        .lock()
        .unwrap()
        .cut_after
        .insert(blob_route.clone(), half);
    let dir = TempDir::new("cs-resume");
    let syncer = syncer(&server, &dir, &signer);

    let (summary, _) = pass(&syncer, vec![bundle.case], None).await;
    assert_eq!(summary.failed, 1);
    assert_eq!(summary.first_error, Some(CaseSyncError::DownloadFailed));
    let partial = dir
        .path()
        .join("cases/downloads")
        .join(bundle.case.manifest_sha256.to_hex())
        .join("blobs")
        .join(format!("{name}.bin"));
    assert_eq!(
        std::fs::metadata(&partial).unwrap().len(),
        half as u64,
        "the partial file is kept for the next pass"
    );
    assert!(!syncer
        .open_store()
        .unwrap()
        .contains(&bundle.case.manifest_sha256));

    let (summary, _) = pass(&syncer, vec![bundle.case], None).await;
    assert_eq!(summary.synced, 1);
    let ranged: Vec<String> = server
        .requests()
        .iter()
        .filter(|r| r.path == blob_route)
        .filter_map(|r| r.headers.get("range").cloned())
        .collect();
    assert_eq!(ranged, vec![format!("bytes={half}-")]);
    assert!(syncer
        .open_store()
        .unwrap()
        .contains(&bundle.case.manifest_sha256));
}

#[tokio::test]
async fn undesired_cases_are_removed_unless_a_session_uses_them() {
    let server = HttpServer::start().await;
    let signer = TestSigner::generate(KEY_ID);
    let first = phantom(&signer, 1);
    let second = phantom(&signer, 2);
    serve(&server, &first);
    serve(&server, &second);
    let dir = TempDir::new("cs-remove");
    let syncer = syncer(&server, &dir, &signer);
    let (summary, _) = pass(&syncer, vec![first.case, second.case], None).await;
    assert_eq!(summary.synced, 2);

    // `first` is no longer desired but a session uses it: kept and reported `removing`.
    let (_, events) = pass(&syncer, vec![second.case], Some(first.case)).await;
    assert!(events
        .iter()
        .any(|e| matches!(e, CaseEvent::Removing(c) if *c == first.case)));
    let store = syncer.open_store().unwrap();
    assert!(store.contains(&first.case.manifest_sha256));

    // The session ended: removed.
    let (_, events) = pass(&syncer, vec![second.case], None).await;
    assert!(events
        .iter()
        .any(|e| matches!(e, CaseEvent::Removed(sha) if *sha == first.case.manifest_sha256)));
    let store = syncer.open_store().unwrap();
    assert!(!store.contains(&first.case.manifest_sha256));
    assert!(store.contains(&second.case.manifest_sha256));
}

fn desired_with_cases(version: u64, cases: &[CaseRef]) -> Value {
    let mut d = desired_data(version, 10);
    d["cases"] = Value::Array(
        cases
            .iter()
            .map(|c| {
                json!({
                    "case_id": c.case_id.to_string(),
                    "case_version": c.case_version,
                    "manifest_sha256": c.manifest_sha256.to_hex()
                })
            })
            .collect(),
    );
    d
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn desired_cases_are_synced_and_reported_through_the_shadow() {
    let broker = start_broker().await;
    let server = HttpServer::start().await;
    let signer = TestSigner::generate(KEY_ID);
    let good = phantom(&signer, 1);
    // At most one entry per case_id in `desired.cases`: the second case is another case.
    let mut tampered = phantom_case(&signer, SECOND_CASE, 1);
    tampered.blobs.values_mut().next().unwrap()[0] ^= 0x80;
    serve(&server, &good);
    serve(&server, &tampered);

    let cloud = Observer::connect(broker, "cloud-cases").await;
    let dir = TempDir::new("cs-agent");
    let rig = rig(dir.path());
    let mut config = config(broker, dir.path(), trust_for(&signer));
    config.http = Some(http_config(&server));
    let agent = start_agent(config, &rig).await;
    wait_until(10, || agent.status().connected, "connected").await;

    cloud
        .publish_desired(desired_with_cases(1, &[good.case, tampered.case]))
        .await;
    let reported = cloud
        .wait_for(15, |o| {
            o.on("state/reported")
                .into_iter()
                .map(|s| s.json()["data"].clone())
                .find(|d| {
                    let cases = d["cases"].as_array().cloned().unwrap_or_default();
                    cases.len() == 2
                        && cases[0]["sync_state"] == json!("synced")
                        && cases[1]["sync_state"] == json!("failed")
                })
        })
        .await;
    assert_eq!(reported["cases"][1]["error"], json!("hash_mismatch"));
    assert_eq!(reported["desired_version_applied"], json!(1));
    // The verification failure raises its alarm.
    cloud
        .wait_for(10, |o| {
            o.on("events")
                .into_iter()
                .find(|s| s.json()["data"]["code"] == json!("case_verification_failed"))
        })
        .await;

    // The cloud fixes the blob; `sync_cases` retries the failed case.
    serve(&server, &phantom_fixed(&signer, &tampered));
    let cmd = CanonicalUuid::random().to_string();
    cloud
        .command(&cmd, "sync_cases", json!({"reverify": false}))
        .await;
    let done = cloud
        .wait_for(15, |o| {
            o.on(&format!("cmd/res/{cmd}"))
                .into_iter()
                .map(|s| s.json()["data"].clone())
                .find(|d| d["status"] != json!("accepted"))
        })
        .await;
    assert_eq!(done["status"], json!("succeeded"), "{done}");
    assert_eq!(done["detail"]["result"], json!({"synced": 2, "failed": 0}));
    let statuses: Vec<String> = cloud
        .on(&format!("cmd/res/{cmd}"))
        .iter()
        .map(|s| s.json()["data"]["status"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(statuses, vec!["accepted", "succeeded"]);
    agent.shutdown().await.unwrap();
}

const SECOND_CASE: &str = "5a1c7e2d-9b3f-4c8a-a6d2-1e0f9b8c7d6e";

/// The same case version with its original (untampered) blobs.
fn phantom_fixed(signer: &TestSigner, tampered: &Published) -> Published {
    let fixed = phantom_case(signer, SECOND_CASE, tampered.case.case_version);
    assert_eq!(fixed.case, tampered.case);
    fixed
}
