//! The `starkpel-edge` command-line tool: headless run, replay (and a tampered log),
//! bundle verification (and a tampered bundle), selftest, bench, and `run --config` stopped
//! by SIGTERM.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use serde_json::Value;
use starkpel_core::session_log::{verify_log_bytes, Verdict};

use crate::edge_support::{server_validator, write_pubkey, Client, Fixture};
use crate::end_to_end::scenario_script;

const BIN: &str = env!("CARGO_BIN_EXE_starkpel-edge");

fn edge(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("NO_COLOR", "1")
        .output()
        .expect("starkpel-edge runs")
}

fn path(p: &Path) -> &str {
    p.to_str().expect("UTF-8 path")
}

fn stdout_json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is not JSON ({e}):\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

#[test]
fn headless_run_produces_a_log_that_replay_accepts_and_tampering_fails() {
    let fx = Fixture::new("cli-headless");
    let script = fx.work.path().join("scenario.json");
    std::fs::write(
        &script,
        serde_json::to_vec_pretty(&scenario_script()).unwrap(),
    )
    .unwrap();
    let log = fx.work.path().join("out/session.jsonl");
    let out = edge(&[
        "run",
        "--headless",
        "--script",
        path(&script),
        "--bundle",
        path(fx.bundle()),
        "--pubkey",
        path(&fx.pubkey),
        "--session-out",
        path(&log),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let summary = stdout_json(&out);
    assert_eq!(summary["clock"], "simulated");
    assert!(summary["ticks"].as_u64().unwrap() >= 9 * 120, "{summary}");
    assert!(
        summary["removed_volume_mm3"].as_f64().unwrap() > 0.0,
        "{summary}"
    );
    assert!(summary["final_state_hash"].is_string(), "{summary}");
    assert!(
        !summary["measurements"].as_array().unwrap().is_empty(),
        "{summary}"
    );
    assert_eq!(summary["log_verdict"], "complete", "{summary}");
    assert_eq!(summary["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(summary["commands_rejected"], 0, "{summary}");

    // The same output file again is refused (never overwrite a log).
    let again = edge(&[
        "run",
        "--headless",
        "--script",
        path(&script),
        "--bundle",
        path(fx.bundle()),
        "--pubkey",
        path(&fx.pubkey),
        "--session-out",
        path(&log),
    ]);
    assert!(!again.status.success());

    let out = edge(&[
        "replay",
        "--session",
        path(&log),
        "--bundle",
        path(fx.bundle()),
        "--pubkey",
        path(&fx.pubkey),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let replay = stdout_json(&out);
    assert_eq!(replay["matches"], true, "{replay}");
    assert!(replay["hashes_compared"].as_u64().unwrap() > 0, "{replay}");

    // Tampered: one digit of a state hash changed.
    let text = std::fs::read_to_string(&log).unwrap();
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let i = lines
        .iter()
        .position(|l| l.contains("\"kind\":\"state_hash\""))
        .expect("a state_hash record");
    let pos = lines[i].find("\"sha256\":\"").expect("hash field") + 10;
    let old = lines[i].as_bytes()[pos];
    let new = if old == b'0' { '1' } else { '0' };
    lines[i].replace_range(pos..=pos, &new.to_string());
    let tampered = fx.work.path().join("tampered.jsonl");
    std::fs::write(&tampered, lines.join("\n") + "\n").unwrap();
    let out = edge(&[
        "replay",
        "--session",
        path(&tampered),
        "--bundle",
        path(fx.bundle()),
        "--pubkey",
        path(&fx.pubkey),
    ]);
    assert!(!out.status.success(), "a tampered log replayed");
}

/// A script that leaves the session open: `run --headless` closes it with an `end_session`
/// command (session-log §3, rule 5: `end_session` as a `command` record followed by
/// `session_end`), and `replay` re-evaluates that command and checks the final hash.
#[test]
fn headless_closes_an_open_session_with_an_end_session_command() {
    let fx = Fixture::new("cli-headless-open");
    let mut doc = serde_json::to_value(scenario_script()).unwrap();
    let steps = doc["steps"].as_array_mut().unwrap();
    let before = steps.len();
    steps.retain(|s| s["command"]["name"] != "end_session");
    assert_eq!(steps.len(), before - 1);
    let script = fx.work.path().join("open.json");
    std::fs::write(&script, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    let log = fx.work.path().join("open.jsonl");
    let out = edge(&[
        "run",
        "--headless",
        "--script",
        path(&script),
        "--bundle",
        path(fx.bundle()),
        "--pubkey",
        path(&fx.pubkey),
        "--session-out",
        path(&log),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let summary = stdout_json(&out);
    assert_eq!(summary["log_verdict"], "complete", "{summary}");
    let text = std::fs::read_to_string(&log).unwrap();
    let records: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let [.., command, end] = records.as_slice() else {
        panic!("log too short");
    };
    assert_eq!(command["kind"], "command", "{command}");
    assert_eq!(command["data"]["command"]["name"], "end_session");
    assert_eq!(command["data"]["status"], "applied");
    assert_eq!(command["data"]["origin"], "local");
    assert_eq!(end["kind"], "session_end", "{end}");
    assert_eq!(end["data"]["reason"], "completed");
    assert_eq!(end["data"]["tick"], command["data"]["tick"]);
    assert_eq!(
        end["data"]["final_state_sha256"],
        summary["final_state_hash"]
    );
    let out = edge(&[
        "replay",
        "--session",
        path(&log),
        "--bundle",
        path(fx.bundle()),
        "--pubkey",
        path(&fx.pubkey),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let replay = stdout_json(&out);
    assert_eq!(replay["matches"], true, "{replay}");
    assert_eq!(replay["final_hash_matches"], true, "{replay}");
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn verify_bundle_accepts_a_valid_bundle_and_rejects_a_tampered_one() {
    let fx = Fixture::new("cli-verify");
    let out = edge(&[
        "verify-bundle",
        "--bundle",
        path(fx.bundle()),
        "--pubkey",
        path(&fx.pubkey),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let summary = stdout_json(&out);
    assert_eq!(summary["signature_verified"], true);
    assert!(summary["blobs"].as_u64().unwrap() >= 3);

    // One byte of one blob changed.
    let copy = fx.work.path().join("tampered-bundle");
    copy_dir(fx.bundle(), &copy);
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(copy.join("manifest.json")).unwrap()).unwrap();
    let (_, blob) = manifest["blobs"]
        .as_object()
        .unwrap()
        .iter()
        .next()
        .unwrap();
    let blob_path = copy.join(blob["path"].as_str().unwrap());
    let mut bytes = std::fs::read(&blob_path).unwrap();
    bytes[0] ^= 0x01;
    std::fs::write(&blob_path, bytes).unwrap();
    let out = edge(&[
        "verify-bundle",
        "--bundle",
        path(&copy),
        "--pubkey",
        path(&fx.pubkey),
    ]);
    assert!(!out.status.success(), "a tampered bundle verified");

    // The manifest changed (signature no longer valid).
    let copy2 = fx.work.path().join("tampered-manifest");
    copy_dir(fx.bundle(), &copy2);
    let text = std::fs::read_to_string(copy2.join("manifest.json")).unwrap();
    std::fs::write(
        copy2.join("manifest.json"),
        text.replacen("\"case_version\": ", "\"case_version\":  ", 1),
    )
    .unwrap();
    let out = edge(&[
        "verify-bundle",
        "--bundle",
        path(&copy2),
        "--pubkey",
        path(&fx.pubkey),
    ]);
    assert!(!out.status.success(), "a modified manifest verified");

    // Another key.
    let other = fx.work.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let wrong = write_pubkey(&other, &[7u8; 32]);
    let out = edge(&[
        "verify-bundle",
        "--bundle",
        path(fx.bundle()),
        "--pubkey",
        path(&wrong),
    ]);
    assert!(!out.status.success(), "verified with the wrong key");
}

fn write_config(fx: &Fixture, extra: &str) -> std::path::PathBuf {
    let text = format!(
        r#"
[runtime]
[runtime.paths]
sessions_dir = "{sessions}"
cases_dir = "{cases}"
[runtime.session]
ticket_required = false
dev_authorized_users = [{{ user_id = "surgeon-a", role = "surgeon" }}, {{ user_id = "surgeon-b", role = "surgeon" }}]

[server]
bind = "127.0.0.1:0"

[case]
bundle_dir = "{bundle}"
pubkey = "{pubkey}"
{extra}
"#,
        sessions = path(&fx.work.path().join("sessions")),
        cases = path(&fx.work.path().join("cases")),
        bundle = path(fx.bundle()),
        pubkey = path(&fx.pubkey),
    );
    let file = fx.work.path().join("edge.toml");
    std::fs::write(&file, text).unwrap();
    file
}

#[test]
fn selftest_and_bench_run_here() {
    let fx = Fixture::new("cli-selftest");
    let config = write_config(&fx, "");
    let out = edge(&["selftest", "--config", path(&config)]);
    let checks = stdout_json(&out);
    assert!(out.status.success(), "{checks}");
    assert!(checks
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["passed"] == true));

    let out = edge(&[
        "bench",
        "--bundle",
        path(fx.bundle()),
        "--pubkey",
        path(&fx.pubkey),
        "--seconds",
        "2",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report = stdout_json(&out);
    assert!(report["ticks"].as_u64().unwrap() > 120, "{report}");
    let stages: Vec<&str> = report["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["stage"].as_str().unwrap())
        .collect();
    for stage in [
        "capture_to_ingress",
        "ingress_to_gesture",
        "sim_step",
        "ingress_to_frame_emit",
    ] {
        assert!(stages.contains(&stage), "{stage} missing: {report}");
    }
    assert!(edge(&[
        "bench",
        "--bundle",
        path(fx.bundle()),
        "--pubkey",
        path(&fx.pubkey),
        "--seconds",
        "0"
    ])
    .status
    .code()
    .is_some_and(|c| c != 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_with_config_stops_cleanly_on_sigterm() {
    let fx = Fixture::new("cli-run");
    let config = write_config(&fx, "");
    let mut child = Command::new(BIN)
        .args(["run", "--config", path(&config)])
        .env("NO_COLOR", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let addr: std::net::SocketAddr = loop {
        let line = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("ready line");
        assert!(!line.contains("ERROR"), "{line}");
        if let Some(rest) = line.split("address=").nth(1) {
            break rest.split_whitespace().next().unwrap().parse().unwrap();
        }
    };
    let mut ctl = Client::connect(addr, server_validator()).await;
    ctl.hello("controller").await;
    let tc_case_ref = serde_json::to_value(fx.tc.case.case_ref()).unwrap();
    ctl.send(
        "command",
        1,
        serde_json::json!({"name": "confirm_case_identity", "params": tc_case_ref}),
    )
    .await;
    ctl.send(
        "command",
        2,
        serde_json::json!({"name": "set_operator", "params": {"user_id": "surgeon-a"}}),
    )
    .await;
    let seq = ctl
        .send(
            "command",
            3,
            serde_json::json!({"name": "start_session", "params": {}}),
        )
        .await;
    let m = ctl
        .wait_for(10, |m| matches!(m, crate::edge_support::Msg::Text(v) if v["data"]["kind"] == "command_result" && v["data"]["ref_seq"] == seq))
        .await
        .expect("start_session result");
    let crate::edge_support::Msg::Text(v) = m else {
        unreachable!()
    };
    assert_eq!(v["data"]["status"], "applied", "{v}");

    let status = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let code = tokio::task::spawn_blocking(move || child.wait().unwrap())
        .await
        .unwrap();
    assert!(code.success(), "exit {code:?}");
    let logs: Vec<_> = std::fs::read_dir(fx.work.path().join("sessions"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    assert_eq!(logs.len(), 1, "{logs:?}");
    let bytes = std::fs::read(&logs[0]).unwrap();
    assert_eq!(verify_log_bytes(&bytes).verdict, Verdict::Complete);
    let last = bytes
        .split(|b| *b == b'\n')
        .rfind(|l| !l.is_empty())
        .unwrap();
    let last: Value = serde_json::from_slice(last).unwrap();
    assert_eq!(last["kind"], "session_end");
    assert_eq!(last["data"]["reason"], "shutdown");
}

#[test]
fn example_configurations_parse_and_keep_the_loopback_default() {
    use starkpel_runtime::edge::config::{EdgeConfig, HandsAdapter, PeripheralAdapter};
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config");
    let dev = EdgeConfig::load(&dir.join("dev-web-simulator.toml")).expect("dev config");
    assert!(dev.server.bind.ip().is_loopback());
    assert_eq!(dev.io.hands, HandsAdapter::Websocket);
    assert_eq!(dev.io.peripheral, PeripheralAdapter::SimNode);
    assert!(!dev.runtime.session.ticket_required);
    assert!(!dev.runtime.session.dev_authorized_users.is_empty());
    assert!(dev.agent_enabled().is_none());

    let headless = EdgeConfig::load(&dir.join("headless.toml")).expect("headless config");
    assert!(headless.agent_enabled().is_none());
    assert!(!headless.runtime.session.dev_authorized_users.is_empty());

    let agent = EdgeConfig::load(&dir.join("agent-dev.toml")).expect("agent config");
    assert!(agent.server.bind.ip().is_loopback());
    assert!(agent.runtime.session.ticket_required);
    assert!(agent.agent_enabled().is_some());
}

#[test]
fn keys_csr_writes_a_private_key_once() {
    let work = starkpel_scene::test_support::TempDir::new("edge-keys");
    let out = work.path().join("keys");
    let args = [
        "keys",
        "csr",
        "--tenant",
        "tenant-test",
        "--device",
        "edge-test-01",
        "--out-dir",
        path(&out),
    ];
    let first = edge(&args);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let key = std::fs::read_to_string(out.join("device.key.pem")).unwrap();
    assert!(key.contains("PRIVATE KEY"));
    let csr = std::fs::read_to_string(out.join("device.csr.pem")).unwrap();
    assert!(csr.contains("CERTIFICATE REQUEST"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(out.join("device.key.pem"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Never overwritten.
    let second = edge(&args);
    assert_eq!(second.status.code(), Some(2));
    assert_eq!(
        std::fs::read_to_string(out.join("device.key.pem")).unwrap(),
        key
    );
}
