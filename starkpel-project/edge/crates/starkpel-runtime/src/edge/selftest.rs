//! `selftest`: checks that this installation can run: the configuration and the `hello` it
//! produces follow the contracts, the monotonic clock advances, the real-time thread ticks
//! on schedule, the peripheral protocol works against the node simulated in Rust, the
//! sessions directory is writable, and the configured bundle (if any) verifies.

use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use starkpel_core::ids::CanonicalUuid;
use starkpel_core::time::{Clock, SystemClock};
use starkpel_core::Validate;

use super::app::{engine_identity, hello_template};
use super::bundle::load_case;
use super::config::EdgeConfig;
use super::peripheral::{spawn_hid_io, HidTransportKind, SimSwitches};
use super::queues::{HandQueue, PeripheralMailbox, RtStats};
use super::rt::{self, RtControl, RtSetup, RtWiring};

/// One check.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Check {
    /// Name.
    pub name: &'static str,
    /// Passed.
    pub passed: bool,
    /// What was seen.
    pub detail: String,
}

fn check(name: &'static str, result: Result<String, String>) -> Check {
    match result {
        Ok(detail) => Check {
            name,
            passed: true,
            detail,
        },
        Err(detail) => Check {
            name,
            passed: false,
            detail,
        },
    }
}

/// Runs every check (about one second).
#[must_use]
pub fn run_selftest(config: &EdgeConfig) -> Vec<Check> {
    let mut checks = vec![check(
        "config",
        config
            .validate()
            .map(|()| "valid".to_owned())
            .map_err(|e| e.to_string()),
    )];
    let case = match &config.case.bundle_dir {
        Some(dir) => {
            let loaded = load_case(dir, config.case.pubkey.as_deref());
            checks.push(check(
                "bundle",
                loaded
                    .as_ref()
                    .map(|c| format!("loaded; signature verified: {}", c.signature_verified()))
                    .map_err(ToString::to_string),
            ));
            loaded.ok().map(Arc::new)
        }
        None => None,
    };
    checks.push(check("hello", hello_contract(config, case.as_deref())));
    checks.push(check("clock", monotonic_clock()));
    checks.push(check(
        "sessions_dir",
        writable(&config.runtime.paths.sessions_dir),
    ));
    checks.push(check("rt_loop", rt_loop(config)));
    checks.push(check("peripheral_protocol", peripheral_protocol()));
    checks
}

fn hello_contract(
    config: &EdgeConfig,
    case: Option<&starkpel_scene::CaseData>,
) -> Result<String, String> {
    let hello = hello_template(config, case, CanonicalUuid::random()).map_err(|e| e.to_string())?;
    hello.validate().map_err(|e| e.to_string())?;
    Ok("server hello follows the ws-protocol contract".to_owned())
}

fn monotonic_clock() -> Result<String, String> {
    let clock = SystemClock::new();
    let a = clock.now().0;
    std::thread::sleep(Duration::from_millis(5));
    let b = clock.now().0;
    if b > a {
        Ok(format!("advanced {} µs over a 5 ms sleep", (b - a) / 1000))
    } else {
        Err("the monotonic clock did not advance".to_owned())
    }
}

fn writable(dir: &Path) -> Result<String, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let probe = dir.join(format!(".selftest-{}", CanonicalUuid::random()));
    std::fs::write(&probe, b"probe").map_err(|e| format!("{}: {e}", dir.display()))?;
    std::fs::remove_file(&probe).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(format!("{} writable", dir.display()))
}

fn rt_loop(config: &EdgeConfig) -> Result<String, String> {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let stats = Arc::new(RtStats::default());
    let (_cmd_tx, cmd_rx) = std::sync::mpsc::sync_channel(8);
    let (ctl_tx, ctl_rx) = std::sync::mpsc::sync_channel(4);
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel(1024);
    let drain = std::thread::spawn(move || while out_rx.blocking_recv().is_some() {});
    let setup = RtSetup {
        config: config.runtime.clone(),
        identity: engine_identity(config, &CanonicalUuid::random()),
        case: None,
        permit: None,
        sink: None,
    };
    let wiring = RtWiring {
        clock,
        stats: Arc::clone(&stats),
        hands: Arc::new(HandQueue::new(8)),
        peripheral: Arc::new(PeripheralMailbox::new(100)),
        commands: cmd_rx,
        control: ctl_rx,
        out: out_tx,
        host_state: Arc::new(AtomicU8::new(0)),
        max_catchup_steps: config.rt.max_catchup_steps,
    };
    let thread = rt::spawn(setup, wiring).map_err(|e| e.to_string())?;
    let run = Duration::from_millis(500);
    std::thread::sleep(run);
    let _ = ctl_tx.send(RtControl::Shutdown);
    let _ = thread.join();
    let _ = drain.join();
    let snap = stats.snapshot();
    let expected = u64::from(config.runtime.rates.tick_rate_hz) / 2;
    if snap.ticks + 2 >= expected / 2 && snap.ticks_lost <= expected / 10 {
        Ok(format!(
            "{} ticks in 0.5 s (schedule: {expected}); lost {}; max compute {} µs",
            snap.ticks,
            snap.ticks_lost,
            snap.max_compute_ns / 1000
        ))
    } else {
        Err(format!(
            "{} ticks in 0.5 s (schedule: {expected}); lost {}",
            snap.ticks, snap.ticks_lost
        ))
    }
}

fn peripheral_protocol() -> Result<String, String> {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let mailbox = Arc::new(PeripheralMailbox::new(100));
    // A long freshness limit: the levels are set once for the whole check.
    let switches = Arc::new(SimSwitches::new(Duration::from_secs(5)));
    switches.set(starkpel_core::peripheral::PeripheralInputs {
        connected: true,
        clutch_pressed: true,
        stop_asserted: false,
        aux_pressed: false,
    });
    let io = spawn_hid_io(
        HidTransportKind::SimNode(switches),
        Arc::clone(&mailbox),
        Arc::new(AtomicU8::new(0)),
        Arc::clone(&clock),
        Duration::from_millis(2),
    )
    .map_err(|e| e.to_string())?;
    let stats = Arc::clone(&io.stats);
    let mut seen = None;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(10));
        if let Some(levels) = mailbox.take_nowait(clock.now().0) {
            if levels.connected && levels.clutch_pressed {
                seen = Some(levels);
                break;
            }
        }
    }
    io.stop();
    match seen {
        Some(_) => Ok(format!(
            "simulated node linked; {} frames accepted",
            stats.frames_ok.load(Ordering::Relaxed)
        )),
        None => Err("no clutch level came through the serial protocol in 1 s".to_owned()),
    }
}
