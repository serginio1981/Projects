//! Glue between a [`Transport`] and a [`PeripheralLink`], for the `hid-io` thread of the
//! runtime and for tests: reads what the transport has, steps the link, writes what the link
//! produced and keeps what the transport could not take yet.
//!
//! The driver reads no clock either: [`LinkDriver::pump`] receives `now`. A thread that runs it
//! calls `pump` whenever it wakes up, and sleeps at most until
//! [`LinkDriver::next_deadline`] (or polls every few milliseconds).

use starkpel_core::peripheral::PeripheralState;
use starkpel_core::time::MonoNs;

use crate::frame::{HostState, DELIMITER};
use crate::link::{InputLatches, LinkEvent, LinkOutput, PeripheralLink};
use crate::transport::{Transport, TransportError};

/// Bytes read from the transport per chunk. Each chunk goes through the link before the next
/// one is read, so the receive buffer stays this size.
pub const READ_CHUNK: usize = 4096;

/// Largest number of bytes read from the transport in one [`LinkDriver::pump`]. A pump reads
/// chunk after chunk until the transport has nothing more, so that the state it returns is the
/// one of the newest bytes available (after a stall of the calling thread the transport may
/// hold seconds of frames); this bound only limits the work of one call against a peer that
/// sends faster than it can be read. 64 KiB are about 5.7 s of a 115200-baud line.
pub const MAX_READ_PER_PUMP: usize = 64 * 1024;

/// Largest backlog of bytes waiting for the transport. When new frames would exceed it, the
/// frames that have not started to leave are dropped (and counted): heartbeats carry the
/// current state, so an old one is worth less than a new one.
pub const MAX_TX_BACKLOG: usize = 256;

/// Counters of the driver (the link keeps its own, see
/// [`PeripheralLink::counters`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DriverStats {
    /// Bytes read from the transport.
    pub bytes_rx: u64,
    /// Bytes taken by the transport.
    pub bytes_tx: u64,
    /// Whole frames dropped because the transport did not take the backlog.
    pub tx_frames_dropped: u64,
    /// Pumps that stopped at [`MAX_READ_PER_PUMP`] with the transport still delivering: the
    /// state of those pumps may not reflect the newest bytes yet.
    pub read_budget_hits: u64,
}

/// A link on a transport.
#[derive(Debug)]
pub struct LinkDriver<T> {
    transport: T,
    link: PeripheralLink,
    out: LinkOutput,
    tx_backlog: Vec<u8>,
    /// The first frame of the backlog has already been partly written.
    tx_mid_frame: bool,
    rx_buf: Vec<u8>,
    closed: bool,
    stats: DriverStats,
}

impl<T: Transport> LinkDriver<T> {
    /// Takes a transport that has just been opened and opens the link on it (queues
    /// `HELLO_REQ` and `HOST_HEARTBEAT`, sent by the first [`LinkDriver::pump`]). A link that
    /// was still open (for example one taken from [`LinkDriver::into_parts`] without closing)
    /// is reopened, see [`PeripheralLink::open`]. The events of opening are available from
    /// [`LinkDriver::events`] until the first pump.
    ///
    /// To reconnect after a transport error, take the link back with
    /// [`LinkDriver::into_parts`] and build a new driver with a new transport: the counters
    /// of the link carry over.
    pub fn new(transport: T, mut link: PeripheralLink, now: MonoNs) -> Self {
        let mut out = LinkOutput::new();
        link.open(now, &mut out);
        let mut driver = Self {
            transport,
            link,
            out: LinkOutput::new(),
            tx_backlog: Vec::with_capacity(MAX_TX_BACKLOG),
            tx_mid_frame: false,
            rx_buf: vec![0; READ_CHUNK],
            closed: false,
            stats: DriverStats::default(),
        };
        driver.queue_tx(&out.tx);
        out.tx.clear();
        driver.out = out;
        driver
    }

    /// Takes the driver apart, for example to reconnect: closes the link at `now` (lost at
    /// once, safe state; the events go to `out`) and returns the transport and the link. A
    /// driver built later with this link keeps its counters. Bytes not yet written are
    /// dropped.
    pub fn into_parts(mut self, now: MonoNs, out: &mut LinkOutput) -> (T, PeripheralLink) {
        self.link.close(now, out);
        (self.transport, self.link)
    }

    /// One round: reads what the transport has (chunk by chunk, each one stepped through the
    /// link at `now`, until the transport has nothing more or [`MAX_READ_PER_PUMP`] bytes
    /// were read), then writes what the transport takes. The events of this round are
    /// available from [`LinkDriver::events`] until the next call.
    ///
    /// When the transport fails, the link is closed (lost at once, safe state; the events
    /// say so) and the error is returned once; [`PeripheralLink::state`] through
    /// [`LinkDriver::link`] gives the resulting state. Later calls return the safe state
    /// without touching the transport.
    ///
    /// # Errors
    /// The transport error that closed the link.
    pub fn pump(&mut self, now: MonoNs) -> Result<PeripheralState, TransportError> {
        self.out.clear();
        if self.closed {
            return Ok(self.link.step(now, &[], &mut self.out));
        }
        let mut out = std::mem::take(&mut self.out);
        let mut failure = None;
        let mut total = 0usize;
        let mut state;
        loop {
            // Fill one chunk; several reads, because a transport may return less than it has.
            let mut n = 0;
            while n < self.rx_buf.len() {
                match self.transport.read(&mut self.rx_buf[n..]) {
                    Ok(0) => break,
                    // A transport that reports more than the slice it was given is not
                    // trusted beyond the slice.
                    Ok(k) => n += k.min(self.rx_buf.len() - n),
                    Err(e) => {
                        failure = Some(e);
                        break;
                    }
                }
            }
            total += n;
            self.stats.bytes_rx = self.stats.bytes_rx.saturating_add(n as u64);
            state = self.link.step(now, &self.rx_buf[..n], &mut out);
            let chunk_full = n == self.rx_buf.len();
            if !chunk_full || failure.is_some() {
                break;
            }
            if total >= MAX_READ_PER_PUMP {
                self.stats.read_budget_hits = self.stats.read_budget_hits.saturating_add(1);
                break;
            }
        }
        self.queue_tx(&out.tx);
        out.tx.clear();
        self.out = out;
        if failure.is_none() {
            failure = self.flush().err();
        }
        match failure {
            None => Ok(state),
            Some(e) => {
                self.closed = true;
                self.tx_backlog.clear();
                self.link.close(now, &mut self.out);
                Err(e)
            }
        }
    }

    /// Events of the last [`LinkDriver::pump`].
    #[must_use]
    pub fn events(&self) -> &[LinkEvent] {
        &self.out.events
    }

    /// See [`PeripheralLink::set_host_state`].
    pub fn set_host_state(&mut self, state: HostState) {
        self.link.set_host_state(state);
    }

    /// See [`PeripheralLink::take_latches`].
    pub fn take_latches(&mut self) -> InputLatches {
        self.link.take_latches()
    }

    /// Instant by which [`LinkDriver::pump`] must run again; `None` once the transport
    /// failed.
    #[must_use]
    pub fn next_deadline(&self) -> Option<MonoNs> {
        if self.closed {
            return None;
        }
        self.link.next_deadline()
    }

    /// The link.
    #[must_use]
    pub const fn link(&self) -> &PeripheralLink {
        &self.link
    }

    /// The transport (for example, to move the inputs of a simulated node).
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// The transport.
    #[must_use]
    pub const fn transport(&self) -> &T {
        &self.transport
    }

    /// Whether the transport failed.
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    /// Bytes waiting for the transport.
    #[must_use]
    pub fn tx_backlog_len(&self) -> usize {
        self.tx_backlog.len()
    }

    /// Driver counters.
    #[must_use]
    pub const fn stats(&self) -> DriverStats {
        self.stats
    }

    fn queue_tx(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self.tx_backlog.len() + bytes.len() > MAX_TX_BACKLOG {
            // Keep only the rest of a frame that is already on the wire (dropping it would
            // glue its head to the next frame); drop the frames that have not started.
            let keep = if self.tx_mid_frame {
                self.tx_backlog
                    .iter()
                    .position(|&b| b == DELIMITER)
                    .map_or(self.tx_backlog.len(), |i| i + 1)
            } else {
                0
            };
            let dropped = self.tx_backlog[keep..]
                .iter()
                .filter(|&&b| b == DELIMITER)
                .count();
            self.stats.tx_frames_dropped =
                self.stats.tx_frames_dropped.saturating_add(dropped as u64);
            self.tx_backlog.truncate(keep);
        }
        self.tx_backlog.extend_from_slice(bytes);
    }

    fn flush(&mut self) -> Result<(), TransportError> {
        while !self.tx_backlog.is_empty() {
            let n = self.transport.write(&self.tx_backlog)?;
            if n == 0 {
                break;
            }
            let n = n.min(self.tx_backlog.len());
            // COBS guarantees that 0x00 only appears as the delimiter.
            self.tx_mid_frame = self.tx_backlog[n - 1] != DELIMITER;
            self.tx_backlog.drain(..n);
            self.stats.bytes_tx = self.stats.bytes_tx.saturating_add(n as u64);
        }
        Ok(())
    }
}
