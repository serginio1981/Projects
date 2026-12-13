//! Peripheral adapters: the `hid-io` thread, which runs the serial protocol of the node
//! (`starkpel-hid`) over a transport and puts the effective levels in the mailbox S2, and the
//! switches of the node simulated in Rust.
//!
//! Transports: a node simulated in Rust ([`starkpel_hid::SimNodeTransport`]), or TCP to the
//! firmware's `pedal-node-sim`. A real serial port is an extension point, not implemented.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use starkpel_core::peripheral::{PeripheralInputs, PeripheralSource};
use starkpel_core::time::{Clock, MonoNs};
use starkpel_hid::link::LinkOutput;
use starkpel_hid::{
    LinkConfig, LinkDriver, PeripheralLink, SimNodeConfig, SimNodeTransport, TcpTransport,
    Transport,
};
use tracing::{info, warn};

use super::queues::PeripheralMailbox;
use super::rt::host_state_from_code;

/// Desired switch positions of the simulated node (set from `peripheral_state` messages of
/// the controller connection). `connected = false` cuts the node-to-host line.
///
/// `specs/ws-protocol.md` §7.3: before the first message, and when no message arrived for
/// `peripheral_timeout_ms`, the simulated peripheral is lost; the node then reads as cut
/// (fail-safe: clutch released, stop asserted on the host side).
#[derive(Debug)]
pub struct SimSwitches {
    desired: Mutex<Option<(PeripheralInputs, Instant)>>,
    timeout: Duration,
}

impl SimSwitches {
    /// Switches that read as lost when not refreshed within `timeout`.
    #[must_use]
    pub fn new(timeout: Duration) -> Self {
        Self {
            desired: Mutex::new(None),
            timeout,
        }
    }

    /// New desired levels.
    pub fn set(&self, levels: PeripheralInputs) {
        *self
            .desired
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((levels, Instant::now()));
    }

    /// The controller left: the line is cut (fail-safe on the host side).
    pub fn release(&self) {
        self.set(PeripheralInputs::DISCONNECTED);
    }

    /// The levels to apply now: the last ones while fresh, otherwise the lost state.
    fn get(&self) -> PeripheralInputs {
        let desired = *self
            .desired
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match desired {
            Some((levels, at)) if at.elapsed() <= self.timeout => levels,
            _ => PeripheralInputs::DISCONNECTED,
        }
    }
}

/// Counters of the `hid-io` thread (agent telemetry).
#[derive(Debug, Default)]
pub struct HidStats {
    /// The link is connected now.
    pub connected: AtomicBool,
    /// Frames accepted.
    pub frames_ok: AtomicU64,
    /// Frames rejected (any reason).
    pub frames_rejected: AtomicU64,
    /// Link losses.
    pub link_losses: AtomicU64,
    /// Transport (re)connections.
    pub connects: AtomicU64,
}

/// Which transport the thread uses.
#[derive(Debug, Clone)]
pub enum HidTransportKind {
    /// Node simulated in Rust, its switches driven by [`SimSwitches`].
    SimNode(Arc<SimSwitches>),
    /// TCP client to a node (the firmware's `pedal-node-sim`), reconnecting on failure.
    Tcp(SocketAddr),
}

/// Handle of the `hid-io` thread.
#[derive(Debug)]
pub struct HidIo {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Counters.
    pub stats: Arc<HidStats>,
}

impl HidIo {
    /// Stops the thread and waits for it.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for HidIo {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Starts the `hid-io` thread.
///
/// # Errors
/// The thread could not be spawned.
pub fn spawn_hid_io(
    kind: HidTransportKind,
    mailbox: Arc<PeripheralMailbox>,
    host_state: Arc<AtomicU8>,
    clock: Arc<dyn Clock>,
    poll: Duration,
) -> std::io::Result<HidIo> {
    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(HidStats::default());
    let thread = {
        let stop = Arc::clone(&stop);
        let stats = Arc::clone(&stats);
        std::thread::Builder::new()
            .name("hid-io".to_owned())
            .spawn(move || match kind {
                HidTransportKind::SimNode(switches) => {
                    let transport =
                        SimNodeTransport::new(SimNodeConfig::default(), Arc::clone(&clock));
                    run_sim_node(
                        transport,
                        &switches,
                        &mailbox,
                        &host_state,
                        &clock,
                        poll,
                        &stop,
                        &stats,
                    );
                }
                HidTransportKind::Tcp(addr) => {
                    run_tcp(addr, &mailbox, &host_state, &clock, poll, &stop, &stats);
                }
            })?
    };
    Ok(HidIo {
        stop,
        thread: Some(thread),
        stats,
    })
}

fn new_link(source: PeripheralSource) -> PeripheralLink {
    // The default configuration of the contract is always valid for these sources.
    match PeripheralLink::new(LinkConfig::new(source)) {
        Ok(link) => link,
        Err(e) => unreachable!("default link configuration rejected: {e}"),
    }
}

/// One round: pump, publish the levels and the latches, update the counters.
fn round<T: Transport>(
    driver: &mut LinkDriver<T>,
    mailbox: &PeripheralMailbox,
    host_state: &AtomicU8,
    now: MonoNs,
    stats: &HidStats,
) -> bool {
    driver.set_host_state(host_state_from_code(host_state.load(Ordering::Relaxed)));
    let result = driver.pump(now);
    let state = driver.link().state();
    let latches = driver.take_latches();
    mailbox.update(state.inputs(), (latches.stop, latches.aux), now.0);
    let c = state.counters;
    stats.connected.store(state.connected, Ordering::Relaxed);
    stats.frames_ok.store(c.frames_ok, Ordering::Relaxed);
    stats.frames_rejected.store(
        c.cobs_errors
            + c.length_errors
            + c.crc_errors
            + c.version_errors
            + c.type_errors
            + c.field_errors,
        Ordering::Relaxed,
    );
    stats.link_losses.store(c.link_losses, Ordering::Relaxed);
    result.is_ok()
}

#[allow(clippy::too_many_arguments)]
fn run_sim_node(
    transport: SimNodeTransport<Arc<dyn Clock>>,
    switches: &SimSwitches,
    mailbox: &PeripheralMailbox,
    host_state: &AtomicU8,
    clock: &Arc<dyn Clock>,
    poll: Duration,
    stop: &AtomicBool,
    stats: &HidStats,
) {
    let mut driver = LinkDriver::new(transport, new_link(PeripheralSource::LinkSim), clock.now());
    stats.connects.fetch_add(1, Ordering::Relaxed);
    let mut applied: Option<PeripheralInputs> = None;
    while !stop.load(Ordering::Relaxed) {
        let desired = switches.get();
        if applied != Some(desired) {
            let t = driver.transport_mut();
            t.advance();
            t.set_node_to_host_cut(!desired.connected);
            let node = t.node_mut();
            node.set_clutch(desired.clutch_pressed);
            node.set_aux(desired.aux_pressed);
            node.set_stop_pressed(desired.stop_asserted);
            applied = Some(desired);
        }
        round(&mut driver, mailbox, host_state, clock.now(), stats);
        std::thread::sleep(poll);
    }
    mailbox.disconnect();
}

fn run_tcp(
    addr: SocketAddr,
    mailbox: &PeripheralMailbox,
    host_state: &AtomicU8,
    clock: &Arc<dyn Clock>,
    poll: Duration,
    stop: &AtomicBool,
    stats: &HidStats,
) {
    // The firmware's `pedal-node-sim` behind TCP is a simulated node, not a serial port.
    let mut link = Some(new_link(PeripheralSource::LinkSim));
    while !stop.load(Ordering::Relaxed) {
        mailbox.disconnect();
        let transport = match TcpTransport::connect(addr, Duration::from_millis(500)) {
            Ok(t) => t,
            Err(e) => {
                warn!(%addr, error = %e, "peripheral node not reachable; retrying");
                sleep_unless_stopped(Duration::from_millis(500), stop);
                continue;
            }
        };
        info!(%addr, "peripheral node connected");
        stats.connects.fetch_add(1, Ordering::Relaxed);
        let Some(l) = link.take() else { break };
        let mut driver = LinkDriver::new(transport, l, clock.now());
        while !stop.load(Ordering::Relaxed) {
            if !round(&mut driver, mailbox, host_state, clock.now(), stats) {
                warn!(%addr, "peripheral link closed; reconnecting");
                break;
            }
            std::thread::sleep(poll);
        }
        let mut out = LinkOutput::new();
        let (_, l) = driver.into_parts(clock.now(), &mut out);
        link = Some(l);
        mailbox.disconnect();
        sleep_unless_stopped(Duration::from_millis(200), stop);
    }
    mailbox.disconnect();
}

fn sleep_unless_stopped(total: Duration, stop: &AtomicBool) {
    let step = Duration::from_millis(20);
    let mut waited = Duration::ZERO;
    while waited < total && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(step);
        waited += step;
    }
}
