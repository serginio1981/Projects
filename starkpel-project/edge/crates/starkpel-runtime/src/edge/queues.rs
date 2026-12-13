//! Bounded, non-blocking exchanges between the I/O threads and the real-time loop
//! (`docs/07-borde-tiempo-real.md`, section 1.1), and the counters the loop publishes.
//!
//! The loop side never waits: it uses `try_lock` (a contended lock is skipped for one tick
//! and counted) or non-blocking channel operations. Producers may wait for a lock briefly.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Mutex, TryLockError};

use starkpel_core::common::SupervisorState;
use starkpel_core::peripheral::PeripheralInputs;

use crate::inputs::IngressFrame;

/// Q1: hand frames into the loop. When full, the oldest frame is dropped and counted.
#[derive(Debug)]
pub struct HandQueue {
    inner: Mutex<VecDeque<IngressFrame>>,
    capacity: usize,
    dropped: AtomicU64,
    contended: AtomicU64,
}

impl HandQueue {
    /// An empty queue of `capacity` frames (at least 1).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Mutex::new(VecDeque::with_capacity(capacity.max(1))),
            capacity: capacity.max(1),
            dropped: AtomicU64::new(0),
            contended: AtomicU64::new(0),
        }
    }

    /// Producer side: appends a frame, dropping the oldest when full.
    pub fn push(&self, frame: IngressFrame) {
        let mut q = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if q.len() >= self.capacity {
            q.pop_front();
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        q.push_back(frame);
    }

    /// Loop side: moves every queued frame into `out` without waiting. A contended lock
    /// leaves the frames for the next tick.
    pub fn drain_nowait(&self, out: &mut Vec<IngressFrame>) {
        match self.inner.try_lock() {
            Ok(mut q) => out.extend(q.drain(..)),
            Err(TryLockError::Poisoned(p)) => out.extend(p.into_inner().drain(..)),
            Err(TryLockError::WouldBlock) => {
                self.contended.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Frames dropped because the queue was full.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy)]
struct MailboxState {
    levels: PeripheralInputs,
    updated_ns: Option<u64>,
    stop_latch: bool,
    aux_latch: bool,
}

/// S2: last-value mailbox of the peripheral levels with retentive stop and auxiliary
/// indicators, so that a stop or an auxiliary press shorter than a tick is not lost.
///
/// The loop applies a staleness timeout: without an update for `timeout_ns` (or before the
/// first one) the peripheral reads as lost (fail-safe levels).
#[derive(Debug)]
pub struct PeripheralMailbox {
    inner: Mutex<MailboxState>,
    timeout_ns: u64,
}

impl PeripheralMailbox {
    /// An empty mailbox (peripheral lost until the first update).
    #[must_use]
    pub fn new(timeout_ms: u32) -> Self {
        Self {
            inner: Mutex::new(MailboxState {
                levels: PeripheralInputs::DISCONNECTED,
                updated_ns: None,
                stop_latch: false,
                aux_latch: false,
            }),
            timeout_ns: u64::from(timeout_ms) * 1_000_000,
        }
    }

    /// Producer side: new effective levels at `now_ns` (runtime clock). `latches` reports a
    /// stop or an auxiliary press seen since the previous update (for example the latches of
    /// the serial link).
    pub fn update(&self, levels: PeripheralInputs, latches: (bool, bool), now_ns: u64) {
        let levels = levels.fail_safe();
        let mut s = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        s.levels = levels;
        s.updated_ns = Some(now_ns);
        s.stop_latch |= levels.stop_asserted || latches.0;
        s.aux_latch |= levels.aux_pressed || latches.1;
    }

    /// Producer side: the source is gone (the controller connection closed, the link
    /// failed): lost at once.
    pub fn disconnect(&self) {
        let mut s = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        s.levels = PeripheralInputs::DISCONNECTED;
        s.updated_ns = None;
        s.stop_latch = true;
        s.aux_latch = false;
    }

    /// Loop side: the effective levels for the tick at `now_ns`, without waiting (`None`
    /// when the lock is contended: the engine keeps the previous levels for one tick).
    #[must_use]
    pub fn take_nowait(&self, now_ns: u64) -> Option<PeripheralInputs> {
        let mut s = match self.inner.try_lock() {
            Ok(s) => s,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        let fresh = s
            .updated_ns
            .is_some_and(|t| now_ns.saturating_sub(t) <= self.timeout_ns);
        if !fresh {
            s.stop_latch = false;
            s.aux_latch = false;
            return Some(PeripheralInputs::DISCONNECTED);
        }
        let mut out = s.levels;
        out.stop_asserted |= s.stop_latch;
        out.aux_pressed |= s.aux_latch;
        s.stop_latch = s.levels.stop_asserted;
        s.aux_latch = s.levels.aux_pressed;
        Some(out.fail_safe())
    }
}

/// Counters and state the loop publishes with atomics (read by the server, the agent bridge,
/// the tests and `bench`).
#[derive(Debug, Default)]
pub struct RtStats {
    /// The loop thread is running.
    pub running: AtomicBool,
    /// Steps completed.
    pub ticks: AtomicU64,
    /// Ticks given up by the late-loop policy (the schedule was shifted).
    pub ticks_lost: AtomicU64,
    /// Steps run back to back to catch up.
    pub catchup_steps: AtomicU64,
    /// Steps whose compute time exceeded the period.
    pub overruns: AtomicU64,
    /// `scene_state` frames produced.
    pub frames: AtomicU64,
    /// Runtime clock of the last completed step, nanoseconds.
    pub last_tick_ns: AtomicU64,
    /// Items the output fan-out could not take (its queue was full).
    pub output_dropped: AtomicU64,
    /// Events among them (a broken guarantee: connections are closed with `internal`).
    pub events_lost: AtomicU64,
    /// Supervisor state (index in [`SUPERVISOR_STATES`]).
    pub supervisor: AtomicU8,
    /// Recorder write errors.
    pub recorder_errors: AtomicU64,
    /// Hand frames consumed by the engine.
    pub hand_frames: AtomicU64,
    /// Ticks in which the hands-lost condition appeared.
    pub tracking_losses: AtomicU64,
    /// Longest step compute time seen, nanoseconds.
    pub max_compute_ns: AtomicU64,
}

/// Order of [`RtStats::supervisor`].
pub const SUPERVISOR_STATES: [SupervisorState; 7] = [
    SupervisorState::Idle,
    SupervisorState::Ready,
    SupervisorState::Active,
    SupervisorState::Degraded,
    SupervisorState::Paused,
    SupervisorState::Stopped,
    SupervisorState::Fault,
];

impl RtStats {
    /// Publishes the supervisor state.
    pub fn set_supervisor(&self, state: SupervisorState) {
        let i = SUPERVISOR_STATES
            .iter()
            .position(|s| *s == state)
            .unwrap_or(0);
        #[allow(clippy::cast_possible_truncation)]
        self.supervisor.store(i as u8, Ordering::Relaxed);
    }

    /// The last published supervisor state.
    #[must_use]
    pub fn supervisor(&self) -> SupervisorState {
        let i = usize::from(self.supervisor.load(Ordering::Relaxed));
        SUPERVISOR_STATES
            .get(i)
            .copied()
            .unwrap_or(SupervisorState::Idle)
    }

    /// Plain copy of the counters.
    #[must_use]
    pub fn snapshot(&self) -> RtStatsSnapshot {
        let l = |a: &AtomicU64| a.load(Ordering::Relaxed);
        RtStatsSnapshot {
            running: self.running.load(Ordering::Relaxed),
            ticks: l(&self.ticks),
            ticks_lost: l(&self.ticks_lost),
            catchup_steps: l(&self.catchup_steps),
            overruns: l(&self.overruns),
            frames: l(&self.frames),
            output_dropped: l(&self.output_dropped),
            events_lost: l(&self.events_lost),
            recorder_errors: l(&self.recorder_errors),
            max_compute_ns: l(&self.max_compute_ns),
        }
    }
}

/// Copy of [`RtStats`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RtStatsSnapshot {
    /// The loop thread is running.
    pub running: bool,
    /// Steps completed.
    pub ticks: u64,
    /// Ticks given up by the late-loop policy.
    pub ticks_lost: u64,
    /// Steps run back to back to catch up.
    pub catchup_steps: u64,
    /// Steps over their period.
    pub overruns: u64,
    /// Frames produced.
    pub frames: u64,
    /// Items the fan-out could not take.
    pub output_dropped: u64,
    /// Events among them.
    pub events_lost: u64,
    /// Recorder write errors.
    pub recorder_errors: u64,
    /// Longest step compute time, nanoseconds.
    pub max_compute_ns: u64,
}
