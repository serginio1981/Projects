//! Integration with the real firmware: starts `pedal-node-sim` (the C firmware of
//! `firmware/pedal-node` built for the host, serving its serial line over TCP) and talks to it
//! through `TcpTransport` + `LinkDriver` with the system clock.
//!
//! Where the executable comes from:
//! 1. the `PEDAL_NODE_SIM` environment variable, if set (it must exist: otherwise this fails);
//! 2. otherwise CMake builds the firmware in `CARGO_TARGET_TMPDIR`;
//! 3. if that is not possible either (no `cmake`, no C compiler, build error), the test is
//!    reported as **ignored**, with the reason, never as passed.
//!
//! Custom harness (`harness = false` in `Cargo.toml`): libtest cannot decide at run time that
//! a test is ignored. The output follows libtest's summary format.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use starkpel_core::peripheral::{PeripheralSource, PeripheralState};
use starkpel_core::time::{Clock, SystemClock};
use starkpel_hid::frame::{EventCode, HostState};
use starkpel_hid::link::{LinkConfig, LinkEvent, PeripheralLink};
use starkpel_hid::{LinkDriver, TcpTransport, Transport, TransportError};

const NAME: &str = "firmware_sim::pedal_node_sim_end_to_end";
const SERIAL: u32 = 0xDEAD_BEEF;
const HW_REV: u8 = 2;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--list") {
        println!("{NAME}: test");
        return;
    }
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    if !filters.is_empty() && !filters.iter().any(|f| NAME.contains(f.as_str())) {
        println!("\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out\n");
        return;
    }
    println!("\nrunning 1 test");
    let outcome = std::panic::catch_unwind(|| match locate_simulator() {
        Ok(exe) => {
            println!("using {}", exe.display());
            run(&exe);
            None
        }
        Err(reason) => Some(reason),
    });
    match outcome {
        Ok(None) => {
            println!("test {NAME} ... ok");
            println!(
                "\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n"
            );
        }
        Ok(Some(reason)) => {
            println!("test {NAME} ... ignored, {reason}");
            println!(
                "\ntest result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out\n"
            );
        }
        Err(_) => {
            println!("test {NAME} ... FAILED");
            println!("\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n");
            std::process::exit(101);
        }
    }
}

/// The executable, or why the test cannot run.
fn locate_simulator() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("PEDAL_NODE_SIM") {
        let path = PathBuf::from(path);
        // Set explicitly: a wrong path is an error of the caller, not a reason to skip.
        assert!(
            path.is_file(),
            "PEDAL_NODE_SIM={} does not name a file",
            path.display()
        );
        return Ok(path);
    }
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../firmware/pedal-node");
    if !source.join("CMakeLists.txt").is_file() {
        return Err(format!(
            "PEDAL_NODE_SIM not set and no firmware sources at {}",
            source.display()
        ));
    }
    let build = Path::new(env!("CARGO_TARGET_TMPDIR")).join("pedal-node-sim-build");
    let run = |args: &[&std::ffi::OsStr]| -> Result<(), String> {
        let output = Command::new("cmake")
            .args(args)
            .output()
            .map_err(|e| format!("PEDAL_NODE_SIM not set and cmake cannot run: {e}"))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "PEDAL_NODE_SIM not set and the CMake build of the firmware failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
                    .lines()
                    .last()
                    .unwrap_or("")
            ))
        }
    };
    run(&[
        "-S".as_ref(),
        source.as_os_str(),
        "-B".as_ref(),
        build.as_os_str(),
        "-DCMAKE_BUILD_TYPE=Release".as_ref(),
    ])?;
    run(&[
        "--build".as_ref(),
        build.as_os_str(),
        "--target".as_ref(),
        "pedal-node-sim".as_ref(),
    ])?;
    let exe = build.join("pedal-node-sim");
    if exe.is_file() {
        Ok(exe)
    } else {
        Err(format!(
            "PEDAL_NODE_SIM not set and CMake produced no {}",
            exe.display()
        ))
    }
}

/// The simulator process; killed if the test panics.
struct Simulator {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    port: u16,
}

impl Simulator {
    fn start(exe: &Path) -> Self {
        let mut child = Command::new(exe)
            .args([
                "0",
                "--serial",
                &SERIAL.to_string(),
                "--hw-rev",
                &HW_REV.to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start pedal-node-sim");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let first = lines
            .recv_timeout(Duration::from_secs(10))
            .expect("LISTENING line");
        let port = first
            .strip_prefix("LISTENING 127.0.0.1 ")
            .and_then(|p| p.trim().parse().ok())
            .unwrap_or_else(|| panic!("unexpected first line: {first:?}"));
        Simulator {
            child,
            stdin,
            lines,
            port,
        }
    }

    /// Sends one stdin command and waits for its `OK` answer.
    fn command(&mut self, cmd: &str) {
        writeln!(self.stdin, "{cmd}").expect("write command");
        self.stdin.flush().expect("flush command");
        let answer = self
            .lines
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("no answer to {cmd:?}"));
        assert!(answer.starts_with("OK"), "{cmd:?} answered {answer:?}");
    }
}

impl Drop for Simulator {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "quit");
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// TCP transport whose transmit side can be muted (the host stops sending, as if its
/// process hung), to make the node raise `host_timeout`.
struct MutableTx {
    inner: TcpTransport,
    muted: Arc<AtomicBool>,
}

impl Transport for MutableTx {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
        self.inner.read(buf)
    }

    fn write(&mut self, data: &[u8]) -> Result<usize, TransportError> {
        if self.muted.load(Ordering::SeqCst) {
            Ok(data.len())
        } else {
            self.inner.write(data)
        }
    }
}

struct Host {
    clock: SystemClock,
    driver: LinkDriver<MutableTx>,
    muted: Arc<AtomicBool>,
    log: Vec<(Duration, LinkEvent)>,
    started: Instant,
}

impl Host {
    fn connect(port: u16) -> Self {
        let clock = SystemClock::new();
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let tcp = TcpTransport::connect(addr, Duration::from_secs(5)).expect("connect");
        let muted = Arc::new(AtomicBool::new(false));
        let transport = MutableTx {
            inner: tcp,
            muted: Arc::clone(&muted),
        };
        let link = PeripheralLink::new(LinkConfig::new(PeripheralSource::LinkSim)).unwrap();
        let driver = LinkDriver::new(transport, link, clock.now());
        Host {
            clock,
            driver,
            muted,
            log: Vec::new(),
            started: Instant::now(),
        }
    }

    fn pump(&mut self) -> PeripheralState {
        let state = self.driver.pump(self.clock.now()).expect("transport error");
        let at = self.started.elapsed();
        self.log
            .extend(self.driver.events().iter().cloned().map(|e| (at, e)));
        state
    }

    /// Pumps every millisecond until `pred` holds; returns the time it took.
    fn wait_for(
        &mut self,
        what: &str,
        limit: Duration,
        pred: impl Fn(&PeripheralState, &[(Duration, LinkEvent)]) -> bool,
    ) -> Duration {
        let start = Instant::now();
        loop {
            let state = self.pump();
            if pred(&state, &self.log) {
                return start.elapsed();
            }
            assert!(
                start.elapsed() < limit,
                "timed out waiting for {what}: {state:?}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn run_for(&mut self, d: Duration) -> PeripheralState {
        let start = Instant::now();
        let mut state = self.pump();
        while start.elapsed() < d {
            std::thread::sleep(Duration::from_millis(1));
            state = self.pump();
        }
        state
    }

    fn saw_event(&self, code: EventCode) -> bool {
        self.log.iter().any(|(_, e)| {
            matches!(e, LinkEvent::NodeEvent { event, applied: true } if event.code == code)
        })
    }
}

fn run(exe: &Path) {
    let mut sim = Simulator::start(exe);
    let mut host = Host::connect(sim.port);
    const LIMIT: Duration = Duration::from_secs(3);

    // HELLO with the identity given on the command line, then STATUS: connected.
    host.wait_for("HELLO", LIMIT, |s, _| s.firmware.is_some());
    let fw = host.driver.link().firmware().unwrap();
    assert_eq!((fw.fw_major, fw.fw_minor, fw.fw_patch), (0, 1, 0));
    assert_eq!(fw.hw_rev, HW_REV);
    assert_eq!(fw.device_serial, SERIAL);
    host.wait_for("first STATUS", LIMIT, |s, _| s.connected);
    host.wait_for("stop released after boot", LIMIT, |s, _| !s.stop_asserted);
    assert!(host.saw_event(EventCode::Boot) || host.saw_event(EventCode::StopReleased));
    println!(
        "  connected and stop released {:?} after connecting",
        host.started.elapsed()
    );

    // Our heartbeats clear host_timeout (it is set from boot until the first one).
    host.wait_for("host_timeout cleared", LIMIT, |s, _| !s.flags.host_timeout);

    // STATUS rate over one second of real time.
    let frames_before = host.driver.link().counters().frames_ok;
    let log_before = host.log.len();
    let state = host.run_for(Duration::from_secs(1));
    let other_frames = host.log[log_before..]
        .iter()
        .filter(|(_, e)| matches!(e, LinkEvent::NodeEvent { .. } | LinkEvent::Hello(_)))
        .count() as u64;
    let statuses = state.counters.frames_ok - frames_before - other_frames;
    println!("  {statuses} STATUS in 1 s of real time");
    assert!((45..=55).contains(&statuses), "{statuses} STATUS in 1 s");

    // Inputs injected on the simulator's stdin produce EVENT frames.
    host.driver.set_host_state(HostState::SessionActive);
    sim.command("clutch 1");
    host.wait_for("clutch_down", LIMIT, |s, _| s.clutch_pressed);
    assert!(host.saw_event(EventCode::ClutchDown));
    host.wait_for("LED engaged", LIMIT, |s, _| {
        s.led_state == Some(starkpel_core::peripheral::LedState::Engaged)
    });
    sim.command("stop 1");
    host.wait_for("stop_asserted", LIMIT, |s, _| s.stop_asserted);
    assert!(host.saw_event(EventCode::StopAsserted));
    sim.command("stop 0");
    host.wait_for("stop_released", LIMIT, |s, _| !s.stop_asserted);
    sim.command("aux 1");
    host.wait_for("aux_down", LIMIT, |s, _| s.aux_pressed);
    sim.command("aux 0");
    host.wait_for("aux_up", LIMIT, |s, _| !s.aux_pressed);
    sim.command("clutch 0");
    host.wait_for("clutch_up", LIMIT, |s, _| !s.clutch_pressed);
    for code in [
        EventCode::StopReleased,
        EventCode::AuxDown,
        EventCode::AuxUp,
        EventCode::ClutchUp,
    ] {
        assert!(host.saw_event(code), "{code:?}");
    }

    // Stop sending heartbeats: the node sets host_timeout about 500 ms after the last one.
    host.driver.set_host_state(HostState::Paused);
    host.pump(); // this heartbeat is the last one the node receives
    host.muted.store(true, Ordering::SeqCst);
    let waited = host.wait_for("host_timeout", LIMIT, |s, _| s.flags.host_timeout);
    println!("  host_timeout seen {waited:?} after the last heartbeat (nominal 500 ms)");
    assert!(
        waited >= Duration::from_millis(480) && waited <= Duration::from_millis(800),
        "{waited:?}"
    );
    assert!(
        host.driver.link().state().connected,
        "the node keeps sending STATUS"
    );
    host.muted.store(false, Ordering::SeqCst);
    host.wait_for("host_timeout cleared again", LIMIT, |s, _| {
        !s.flags.host_timeout
    });

    // The link stayed clean: no rejected frame, no gap, no anomaly, no loss.
    let c = *host.driver.link().counters();
    assert_eq!(
        c.cobs_errors
            + c.length_errors
            + c.crc_errors
            + c.version_errors
            + c.type_errors
            + c.field_errors,
        0,
        "{c:?}"
    );
    assert_eq!(c.seq_anomalies, 0, "{c:?}");
    assert_eq!(c.frames_lost, 0, "{c:?}");
    assert_eq!(c.link_losses, 0, "{c:?}");
    println!("  counters: {c:?}");

    // The simulator exits: the connection closes and the link is lost (safe state).
    drop(sim);
    let start = Instant::now();
    loop {
        match host.driver.pump(host.clock.now()) {
            Err(TransportError::Closed) => break,
            Err(e) => panic!("unexpected transport error: {e}"),
            Ok(_) => {}
        }
        assert!(start.elapsed() < LIMIT, "the connection did not close");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(host.driver.is_closed());
    let state = host.driver.link().state();
    assert_eq!(
        state.inputs(),
        starkpel_core::peripheral::PeripheralInputs::DISCONNECTED
    );
    assert_eq!(state.counters.link_losses, 1);
    assert_eq!(host.driver.next_deadline(), None);
}
