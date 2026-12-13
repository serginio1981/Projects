//! Integration with the real firmware: starts `pedal-node-sim` (the C firmware of
//! `firmware/pedal-node` built for the host, serving its serial line over TCP) and talks to it
//! through `TcpTransport` + `LinkDriver` with the system clock.
//!
//! Where the executable comes from:
//! 1. the `PEDAL_NODE_SIM` environment variable, if set (it must exist: otherwise every test
//!    fails);
//! 2. otherwise CMake builds the firmware in `CARGO_TARGET_TMPDIR`;
//! 3. if that is not possible either (no `cmake`, no C compiler, build error), every test is
//!    reported as **ignored**, with the reason, never as passed.
//!
//! Custom harness (`harness = false` in `Cargo.toml`): libtest cannot decide at run time that
//! a test is ignored. The output follows libtest's format and the usual arguments are
//! understood (name filters, `--exact`, `--skip`, `--list`, `--ignored`, options with a value
//! such as `--test-threads 1`); the tests always run one after the other.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use starkpel_core::peripheral::{LedState, PeripheralInputs, PeripheralSource, PeripheralState};
use starkpel_core::time::{Clock, MonoNs, SystemClock};
use starkpel_hid::frame::{EventCode, HostState, NodeMessage, DELIMITER};
use starkpel_hid::link::{LinkConfig, LinkEvent, LinkOutput, LossCause, PeripheralLink};
use starkpel_hid::stream::StreamDecoder;
use starkpel_hid::{LinkDriver, TcpTransport, Transport, TransportError};

const SERIAL: u32 = 0xDEAD_BEEF;
const HW_REV: u8 = 2;
/// Generous bound for anything that should take a few tens of milliseconds.
const LIMIT: Duration = Duration::from_secs(3);

type TestFn = fn(&Path);

const TESTS: [(&str, TestFn); 5] = [
    ("firmware_sim::pedal_node_sim_end_to_end", end_to_end),
    (
        "firmware_sim::silent_node_is_lost_after_100_ms_and_recovers",
        silent_node,
    ),
    (
        "firmware_sim::watchdog_reset_is_seen_as_a_node_restart",
        watchdog_reset,
    ),
    (
        "firmware_sim::reconnection_after_the_host_closes_the_line",
        reconnection,
    ),
    (
        "firmware_sim::garbage_and_lost_frames_on_the_line",
        dirty_line,
    ),
];

// ------------------------------------------------------------------------------------------
// Harness
// ------------------------------------------------------------------------------------------

/// The libtest arguments this harness understands.
#[derive(Default)]
struct Args {
    list: bool,
    exact: bool,
    only_ignored: bool,
    filters: Vec<String>,
    skips: Vec<String>,
}

impl Args {
    fn parse(mut raw: impl Iterator<Item = String>) -> Self {
        // libtest options that take a value (`--name value` or `--name=value`).
        const WITH_VALUE: [&str; 6] = [
            "--test-threads",
            "--format",
            "--color",
            "--logfile",
            "--shuffle-seed",
            "-Z",
        ];
        let mut args = Args::default();
        while let Some(a) = raw.next() {
            if a == "--list" {
                args.list = true;
            } else if a == "--exact" {
                args.exact = true;
            } else if a == "--ignored" {
                args.only_ignored = true;
            } else if a == "--skip" {
                args.skips.extend(raw.next());
            } else if let Some(skip) = a.strip_prefix("--skip=") {
                args.skips.push(skip.to_owned());
            } else if WITH_VALUE.contains(&a.as_str()) {
                raw.next();
            } else if !a.starts_with('-') {
                args.filters.push(a);
            }
            // Any other flag (--nocapture, --include-ignored, -q, --opt=value…) changes
            // nothing here.
        }
        args
    }

    fn matches(&self, pattern: &str, name: &str) -> bool {
        if self.exact {
            name == pattern
        } else {
            name.contains(pattern)
        }
    }

    fn selects(&self, name: &str) -> bool {
        // None of these tests is marked ignored, so `--ignored` (only ignored tests) runs none.
        !self.only_ignored
            && (self.filters.is_empty() || self.filters.iter().any(|f| self.matches(f, name)))
            && !self.skips.iter().any(|s| self.matches(s, name))
    }
}

/// Where the simulator executable stands.
enum Located {
    Exe(PathBuf),
    /// The test cannot run here: reported as ignored.
    Unavailable(String),
    /// A setting of the caller is wrong: reported as a failure.
    Misconfigured(String),
}

fn main() {
    let args = Args::parse(std::env::args().skip(1));
    let selected: Vec<(&str, TestFn)> = TESTS
        .iter()
        .copied()
        .filter(|(name, _)| args.selects(name))
        .collect();
    let filtered_out = TESTS.len() - selected.len();
    if args.list {
        for (name, _) in &selected {
            println!("{name}: test");
        }
        return;
    }
    println!("\nrunning {} tests", selected.len());
    let located = if selected.is_empty() {
        Located::Unavailable(String::new())
    } else {
        locate_simulator()
    };
    if let Located::Exe(exe) = &located {
        println!("using {}", exe.display());
    }
    let (mut passed, mut failed, mut ignored) = (0, 0, 0);
    for (name, test) in selected {
        match &located {
            Located::Exe(exe) => {
                println!("{name}:");
                if std::panic::catch_unwind(|| test(exe)).is_ok() {
                    println!("test {name} ... ok");
                    passed += 1;
                } else {
                    println!("test {name} ... FAILED");
                    failed += 1;
                }
            }
            Located::Unavailable(reason) => {
                println!("test {name} ... ignored, {reason}");
                ignored += 1;
            }
            Located::Misconfigured(reason) => {
                eprintln!("{reason}");
                println!("test {name} ... FAILED");
                failed += 1;
            }
        }
    }
    let verdict = if failed == 0 { "ok" } else { "FAILED" };
    println!(
        "\ntest result: {verdict}. {passed} passed; {failed} failed; {ignored} ignored; \
         0 measured; {filtered_out} filtered out\n"
    );
    if failed > 0 {
        std::process::exit(101);
    }
}

/// The executable, or why the tests cannot run.
fn locate_simulator() -> Located {
    if let Some(path) = std::env::var_os("PEDAL_NODE_SIM") {
        let path = PathBuf::from(path);
        // Set explicitly: a wrong path is an error of the caller, not a reason to skip.
        if !path.is_file() {
            return Located::Misconfigured(format!(
                "PEDAL_NODE_SIM={} does not name a file",
                path.display()
            ));
        }
        return Located::Exe(path);
    }
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../firmware/pedal-node");
    if !source.join("CMakeLists.txt").is_file() {
        return Located::Unavailable(format!(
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
    let configured = run(&[
        "-S".as_ref(),
        source.as_os_str(),
        "-B".as_ref(),
        build.as_os_str(),
        "-DCMAKE_BUILD_TYPE=Release".as_ref(),
    ]);
    let built = configured.and_then(|()| {
        run(&[
            "--build".as_ref(),
            build.as_os_str(),
            "--target".as_ref(),
            "pedal-node-sim".as_ref(),
        ])
    });
    if let Err(reason) = built {
        return Located::Unavailable(reason);
    }
    let exe = build.join("pedal-node-sim");
    if exe.is_file() {
        Located::Exe(exe)
    } else {
        Located::Unavailable(format!(
            "PEDAL_NODE_SIM not set and CMake produced no {}",
            exe.display()
        ))
    }
}

// ------------------------------------------------------------------------------------------
// The simulator process and the host
// ------------------------------------------------------------------------------------------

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

    /// The `STATS` line of the node (its own counters).
    fn stats(&mut self) -> String {
        writeln!(self.stdin, "stats").expect("write command");
        self.stdin.flush().expect("flush command");
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(5))
            .expect("STATS line");
        let ok = self
            .lines
            .recv_timeout(Duration::from_secs(5))
            .expect("OK stats");
        assert!(
            line.starts_with("STATS") && ok.starts_with("OK"),
            "{line} {ok}"
        );
        line
    }
}

/// Value of `key=` in a `STATS` line.
fn stat(line: &str, key: &str) -> u64 {
    line.split_whitespace()
        .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| panic!("no {key} in {line}"))
}

impl Drop for Simulator {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "quit");
        let _ = self.stdin.flush();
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

/// Alterations of the node-to-host direction, applied frame by frame: every
/// `drop_every`-th frame is dropped whole and every `garbage_every`-th frame is preceded by
/// a run of random bytes closed by a delimiter (so the frame itself stays intact).
struct Dirty {
    rng: ChaCha8Rng,
    drop_every: u64,
    garbage_every: u64,
    /// Frames before this count are never touched (the boot `HELLO` starts the tracking).
    spare_first: u64,
    partial: Vec<u8>,
    ready: VecDeque<u8>,
    frames: u64,
    /// Frames dropped and followed by a delivered frame (the only gaps the host can see).
    dropped: u64,
    dropped_unseen: u64,
    /// Rejects the injected garbage must cause, according to a fresh decoder.
    expected_rejects: u64,
    garbage_runs: u64,
}

impl Dirty {
    fn new(seed: u64) -> Self {
        Self {
            rng: ChaCha8Rng::seed_from_u64(seed),
            drop_every: 7,
            garbage_every: 3,
            spare_first: 10,
            partial: Vec::new(),
            ready: VecDeque::new(),
            frames: 0,
            dropped: 0,
            dropped_unseen: 0,
            expected_rejects: 0,
            garbage_runs: 0,
        }
    }

    fn take(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.partial.push(b);
            if b != DELIMITER {
                continue;
            }
            let frame = std::mem::take(&mut self.partial);
            if frame.len() == 1 {
                self.ready.extend(frame); // a lone delimiter
                continue;
            }
            self.frames += 1;
            let k = self.frames;
            if k > self.spare_first && k.is_multiple_of(self.drop_every) {
                self.dropped_unseen += 1;
                continue;
            }
            self.dropped += std::mem::take(&mut self.dropped_unseen);
            if k > self.spare_first && k.is_multiple_of(self.garbage_every) {
                let len = self.rng.gen_range(1..60);
                let mut garbage: Vec<u8> = (0..len)
                    .map(|_| {
                        if self.rng.gen_ratio(1, 20) {
                            0
                        } else {
                            self.rng.gen()
                        }
                    })
                    .collect();
                garbage.push(DELIMITER);
                let mut d = StreamDecoder::<NodeMessage>::new();
                self.expected_rejects += d.feed(&garbage).filter(Result::is_err).count() as u64;
                self.garbage_runs += 1;
                self.ready.extend(garbage);
            }
            self.ready.extend(frame);
        }
    }
}

/// TCP line between the host and the simulator. The host-to-node direction can be muted (the
/// host process hangs, as far as the node can tell); the node-to-host direction can be made
/// dirty.
struct Line {
    tcp: TcpTransport,
    muted: bool,
    dirty: Option<Dirty>,
}

impl Transport for Line {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
        let Some(dirty) = self.dirty.as_mut() else {
            return self.tcp.read(buf);
        };
        let mut chunk = [0u8; 256];
        loop {
            let n = self.tcp.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            dirty.take(&chunk[..n]);
        }
        let n = buf.len().min(dirty.ready.len());
        for (slot, b) in buf.iter_mut().zip(dirty.ready.drain(..n)) {
            *slot = b;
        }
        Ok(n)
    }

    fn write(&mut self, data: &[u8]) -> Result<usize, TransportError> {
        if self.muted {
            Ok(data.len())
        } else {
            self.tcp.write(data)
        }
    }
}

struct Host {
    clock: SystemClock,
    driver: LinkDriver<Line>,
    /// Events with the time of the pump that produced them.
    log: Vec<(MonoNs, LinkEvent)>,
}

impl Host {
    fn connect(port: u16, dirty: Option<Dirty>) -> Self {
        let clock = SystemClock::new();
        let link = PeripheralLink::new(LinkConfig::new(PeripheralSource::LinkSim)).unwrap();
        let driver = LinkDriver::new(Self::line(port, dirty), link, clock.now());
        Host {
            clock,
            driver,
            log: Vec::new(),
        }
    }

    fn line(port: u16, dirty: Option<Dirty>) -> Line {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        Line {
            tcp: TcpTransport::connect(addr, Duration::from_secs(5)).expect("connect"),
            muted: false,
            dirty,
        }
    }

    fn pump(&mut self) -> PeripheralState {
        let now = self.clock.now();
        let state = self.driver.pump(now).expect("transport error");
        assert!(state.inputs().is_fail_safe());
        self.log
            .extend(self.driver.events().iter().cloned().map(|e| (now, e)));
        state
    }

    /// Pumps every millisecond until `pred` holds; returns the time it took.
    fn wait_for(
        &mut self,
        what: &str,
        limit: Duration,
        pred: impl Fn(&PeripheralState) -> bool,
    ) -> Duration {
        let start = Instant::now();
        loop {
            let state = self.pump();
            if pred(&state) {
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

    fn saw_applied(&self, code: EventCode) -> bool {
        self.log.iter().any(|(_, e)| {
            matches!(e, LinkEvent::NodeEvent { event, applied: true } if event.code == code)
        })
    }

    /// Up to the stop released after boot and the first heartbeat taken by the node.
    fn wait_ready(&mut self) {
        self.wait_for("HELLO", LIMIT, |s| s.firmware.is_some());
        self.wait_for("first STATUS", LIMIT, |s| s.connected);
        self.wait_for("stop released after boot", LIMIT, |s| !s.stop_asserted);
        self.wait_for("host_timeout cleared", LIMIT, |s| !s.flags.host_timeout);
    }
}

fn reject_total(s: &PeripheralState) -> u64 {
    let c = &s.counters;
    c.cobs_errors
        + c.length_errors
        + c.crc_errors
        + c.version_errors
        + c.type_errors
        + c.field_errors
}

// ------------------------------------------------------------------------------------------
// Tests
// ------------------------------------------------------------------------------------------

/// HELLO, boot sequence, STATUS cadence, EVENT frames for inputs injected on stdin, LED,
/// `host_timeout` when the host stops sending, and closure when the simulator exits.
fn end_to_end(exe: &Path) {
    let mut sim = Simulator::start(exe);
    let mut host = Host::connect(sim.port, None);

    // HELLO with the identity given on the command line, then STATUS: connected.
    host.wait_for("HELLO", LIMIT, |s| s.firmware.is_some());
    let fw = host.driver.link().firmware().unwrap();
    assert_eq!((fw.fw_major, fw.fw_minor, fw.fw_patch), (0, 1, 0));
    assert_eq!(fw.hw_rev, HW_REV);
    assert_eq!(fw.device_serial, SERIAL);
    host.wait_for("first STATUS", LIMIT, |s| s.connected);
    // Boot sequence of the contract (section 8.2): HELLO, then EVENT boot with the stop
    // asserted, before the first STATUS; the EVENT is reported but not applied.
    let connected_at = host
        .log
        .iter()
        .position(|(_, e)| *e == LinkEvent::Connected)
        .unwrap();
    let before = &host.log[..connected_at];
    assert!(before.iter().any(|(_, e)| matches!(e, LinkEvent::Hello(_))));
    assert!(before.iter().any(|(_, e)| matches!(
        e,
        LinkEvent::NodeEvent { event, applied: false }
            if event.code == EventCode::Boot && event.inputs.stop_asserted()
    )));
    assert!(host.driver.link().state().stop_asserted);
    let waited = host.wait_for("stop released after boot", LIMIT, |s| !s.stop_asserted);
    assert!(host.saw_applied(EventCode::StopReleased));
    println!("  connected, stop released {waited:?} after the first STATUS");

    // Our heartbeats clear host_timeout (it is set from boot until the first one).
    host.wait_for("host_timeout cleared", LIMIT, |s| !s.flags.host_timeout);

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
    host.wait_for("clutch_down", LIMIT, |s| s.clutch_pressed);
    assert!(host.saw_applied(EventCode::ClutchDown));
    host.wait_for("LED engaged", LIMIT, |s| {
        s.led_state == Some(LedState::Engaged)
    });
    sim.command("stop 1");
    host.wait_for("stop_asserted", LIMIT, |s| s.stop_asserted);
    assert!(host.saw_applied(EventCode::StopAsserted));
    assert!(host.driver.take_latches().stop);
    sim.command("stop 0");
    host.wait_for("stop_released", LIMIT, |s| !s.stop_asserted);
    sim.command("aux 1");
    host.wait_for("aux_down", LIMIT, |s| s.aux_pressed);
    sim.command("aux 0");
    host.wait_for("aux_up", LIMIT, |s| !s.aux_pressed);
    sim.command("clutch 0");
    host.wait_for("clutch_up", LIMIT, |s| !s.clutch_pressed);
    for code in [
        EventCode::StopReleased,
        EventCode::AuxDown,
        EventCode::AuxUp,
        EventCode::ClutchUp,
    ] {
        assert!(host.saw_applied(code), "{code:?}");
    }

    // Stop sending heartbeats: the node sets host_timeout about 500 ms after the last one.
    host.driver.set_host_state(HostState::Paused);
    host.pump(); // this heartbeat is the last one the node receives
    host.driver.transport_mut().muted = true;
    let waited = host.wait_for("host_timeout", LIMIT, |s| s.flags.host_timeout);
    println!("  host_timeout seen {waited:?} after the last heartbeat (nominal 500 ms)");
    assert!(
        waited >= Duration::from_millis(480) && waited <= Duration::from_millis(800),
        "{waited:?}"
    );
    assert!(
        host.driver.link().state().connected,
        "the node keeps sending STATUS"
    );
    assert_eq!(
        host.driver.link().state().led_state,
        Some(LedState::StoppedOrFault)
    );
    host.driver.transport_mut().muted = false;
    host.wait_for("host_timeout cleared again", LIMIT, |s| {
        !s.flags.host_timeout
    });

    // The link stayed clean: no rejected frame, no gap, no anomaly, no loss.
    let state = host.driver.link().state();
    let c = state.counters;
    assert_eq!(reject_total(&state), 0, "{c:?}");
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
    assert_eq!(state.inputs(), PeripheralInputs::DISCONNECTED);
    assert_eq!(state.counters.link_losses, 1);
    assert_eq!(host.driver.next_deadline(), None);
}

/// The firmware loop stops for 300 ms (`stall`): no STATUS. The host declares the
/// peripheral lost a little over 100 ms after the last STATUS (clutch released and stop
/// asserted although the pedal is still held), and when the loop resumes the node reports
/// the blind interval (stop asserted) and the link reconnects.
fn silent_node(exe: &Path) {
    let mut sim = Simulator::start(exe);
    let mut host = Host::connect(sim.port, None);
    host.wait_ready();
    sim.command("clutch 1");
    host.wait_for("clutch_down", LIMIT, |s| s.clutch_pressed);

    let log_before = host.log.len();
    sim.command("stall 300");
    host.wait_for("loss", LIMIT, |s| !s.connected);
    let (lost_at, last_status) = host.log[log_before..]
        .iter()
        .find_map(|(t, e)| match e {
            LinkEvent::Lost(LossCause::StatusTimeout { last_status }) => Some((*t, *last_status)),
            _ => None,
        })
        .expect("Lost(StatusTimeout)");
    let silence = lost_at - last_status;
    println!("  lost {silence:?} after the last STATUS (rule: more than 100 ms)");
    assert!(silence > Duration::from_millis(100), "{silence:?}");
    assert!(silence <= Duration::from_millis(160), "{silence:?}");
    assert_eq!(
        host.driver.link().state().inputs(),
        PeripheralInputs::DISCONNECTED,
        "fail-safe while the clutch is still physically held"
    );

    // The loop resumes: the node distrusts what it knew (stop asserted, clutch released)
    // and the first STATUS reconnects the link with those levels.
    let gap = host.wait_for("reconnection", LIMIT, |s| s.connected);
    println!("  reconnected {gap:?} after the loss");
    let connected_at = host.log[log_before..]
        .iter()
        .position(|(_, e)| *e == LinkEvent::Connected)
        .unwrap()
        + log_before;
    match &host.log[connected_at + 1].1 {
        LinkEvent::InputsChanged { current, .. } => {
            assert!(current.connected && current.stop_asserted, "{current:?}");
        }
        other => panic!("expected InputsChanged after Connected, got {other:?}"),
    }
    host.wait_for("stop released after the blind interval", LIMIT, |s| {
        !s.stop_asserted && s.clutch_pressed
    });
    let c = *host.driver.link().counters();
    assert_eq!(c.link_losses, 1, "{c:?}");
    assert_eq!(c.frames_lost + c.seq_anomalies, 0, "{c:?}");
    let stats = sim.stats();
    assert!(stat(&stats, "sample_gaps") >= 1, "{stats}");
}

/// The firmware loop stops for longer than the simulated watchdog (1000 ms): the node
/// restarts. The host sees a loss, then `HELLO`, `EVENT boot` and STATUS with
/// `watchdog_reset`, without counting a `seq` anomaly.
fn watchdog_reset(exe: &Path) {
    let mut sim = Simulator::start(exe);
    let mut host = Host::connect(sim.port, None);
    host.wait_ready();
    assert!(!host.driver.link().state().flags.watchdog_reset);
    let hellos_before = host
        .log
        .iter()
        .filter(|(_, e)| matches!(e, LinkEvent::Hello(_)))
        .count();

    let log_before = host.log.len();
    let started = Instant::now();
    sim.command("stall 1500");
    host.wait_for("loss", LIMIT, |s| !s.connected);
    host.wait_for("reconnection after the reset", LIMIT, |s| s.connected);
    let back = started.elapsed();
    println!("  reconnected {back:?} after the stall command (watchdog 1000 ms)");
    assert!(back >= Duration::from_millis(900), "{back:?}");
    let state = host.driver.link().state();
    assert!(state.flags.watchdog_reset, "{state:?}");
    let after = &host.log[log_before..];
    let connected_at = after
        .iter()
        .position(|(_, e)| *e == LinkEvent::Connected)
        .unwrap();
    match &after[connected_at + 1].1 {
        LinkEvent::InputsChanged { current, .. } => {
            assert!(current.stop_asserted, "a restarted node asserts the stop");
        }
        other => panic!("expected InputsChanged after Connected, got {other:?}"),
    }
    assert!(after.iter().any(|(_, e)| matches!(e, LinkEvent::Hello(_))));
    assert!(after.iter().any(|(_, e)| matches!(
        e,
        LinkEvent::NodeEvent { event, .. }
            if event.code == EventCode::Boot && event.flags.watchdog_reset()
    )));
    assert!(
        host.log
            .iter()
            .filter(|(_, e)| matches!(e, LinkEvent::Hello(_)))
            .count()
            > hellos_before
    );
    host.wait_for("stop released after the restart", LIMIT, |s| {
        !s.stop_asserted
    });
    let c = *host.driver.link().counters();
    assert_eq!(c.link_losses, 1, "{c:?}");
    assert_eq!(c.seq_anomalies, 0, "HELLO announced the restart: {c:?}");
    assert_eq!(c.frames_lost, 0, "{c:?}");
    assert_eq!(reject_total(&state), 0, "{c:?}");
}

/// The host closes the line (as when the serial device disappears and comes back) and
/// connects again with the same link: the node boots again (the simulator powers it from the
/// line), the link asks for HELLO again, reconnects, and keeps its counters.
fn reconnection(exe: &Path) {
    let sim = Simulator::start(exe);
    let mut host = Host::connect(sim.port, None);
    host.wait_ready();
    let before = *host.driver.link().counters();

    let mut out = LinkOutput::new();
    let now = host.clock.now();
    let (line, link) = host.driver.into_parts(now, &mut out);
    drop(line);
    assert_eq!(out.events[0], LinkEvent::Lost(LossCause::TransportClosed));
    assert_eq!(link.inputs(), PeripheralInputs::DISCONNECTED);
    assert_eq!(link.firmware().map(|f| f.device_serial), Some(SERIAL));

    // New connection, same link.
    host.driver = LinkDriver::new(Host::line(sim.port, None), link, host.clock.now());
    host.log.clear();
    let state = host.pump();
    assert!(!state.connected && state.firmware.is_none(), "{state:?}");
    host.wait_ready();
    let c = *host.driver.link().counters();
    assert!(
        c.frames_ok > before.frames_ok + 2,
        "counters carried over: {c:?}"
    );
    assert_eq!(c.link_losses, before.link_losses + 1, "{c:?}");
    assert_eq!(c.seq_anomalies + c.frames_lost, 0, "{c:?}");
    assert_eq!(reject_total(&host.driver.link().state()), 0);
    assert_eq!(
        host.driver.link().firmware().map(|f| f.device_serial),
        Some(SERIAL)
    );
}

/// The node-to-host direction loses whole frames and carries random garbage between frames.
/// Every lost frame is counted from `seq`, every piece of garbage is rejected and counted,
/// no frame is mistaken for a loss of the peripheral (the gaps stay under 100 ms) and the
/// inputs injected on stdin still come through.
fn dirty_line(exe: &Path) {
    let mut sim = Simulator::start(exe);
    let mut host = Host::connect(sim.port, Some(Dirty::new(0x00D1_2717)));
    host.wait_ready();
    host.driver.set_host_state(HostState::SessionActive);
    sim.command("clutch 1");
    host.wait_for("clutch_down", LIMIT, |s| s.clutch_pressed);
    host.run_for(Duration::from_millis(500));
    sim.command("clutch 0");
    host.wait_for("clutch_up", LIMIT, |s| !s.clutch_pressed);
    let state = host.run_for(Duration::from_millis(800));
    // Every byte that went through the alteration was delivered to the link.
    let dirty = host.driver.transport().dirty.as_ref().unwrap();
    assert!(dirty.ready.is_empty());
    let (dropped, garbage_runs, expected_rejects) =
        (dirty.dropped, dirty.garbage_runs, dirty.expected_rejects);
    let c = state.counters;
    println!(
        "  {} frames, {dropped} dropped, {garbage_runs} garbage runs, counters: {c:?}",
        dirty.frames
    );
    assert!(dropped >= 5 && garbage_runs >= 10, "too short a run");
    assert_eq!(c.frames_lost, dropped, "every dropped frame is counted");
    assert_eq!(c.seq_anomalies, 0, "{c:?}");
    assert_eq!(reject_total(&state), expected_rejects, "{c:?}");
    assert!(expected_rejects > 0);
    assert_eq!(c.link_losses, 0, "gaps of 40 ms are not a loss: {c:?}");
    assert!(state.connected && !state.clutch_pressed && !state.stop_asserted);
    let stats = sim.stats();
    assert_eq!(stat(&stats, "tx_frames_dropped"), 0, "{stats}");
    assert_eq!(stat(&stats, "tx_frames_stale"), 0, "{stats}");
}
