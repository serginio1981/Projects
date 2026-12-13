//! Wall-clock reliability (`specs/signed-documents.md`, section 6.3).
//!
//! Tickets and command expiry depend on the table's wall clock, which keeps running offline.
//! The clock is **not reliable** when:
//!
//! - it has never been synchronised and the table has no battery-backed real-time clock;
//! - the current time is earlier than the highest time ever seen by more than the allowed
//!   rollback (5 minutes, provisional). It stays unreliable until the next synchronisation.
//!
//! The highest time seen ("high-water mark") and the flags are kept on disk so a restart does
//! not forget a rollback. Synchronisation itself (NTP, chrony, a time service) is outside the
//! agent: the integration reports it with [`ClockGuard::mark_synchronised`].

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use starkpel_core::time::Timestamp;

use crate::persist::{self, PersistError};

/// Maximum backwards step tolerated before the clock is declared rolled back (provisional).
pub const DEFAULT_MAX_ROLLBACK: Duration = Duration::from_secs(5 * 60);

/// How far the high-water mark must advance before it is written to disk again. Bounds the
/// write rate; after a restart the mark may be up to this much behind (less strict, never
/// stricter).
const PERSIST_STEP_MICROS: i64 = 60 * 1_000_000;

/// Clock policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockConfig {
    /// The board has a battery-backed real-time clock: its time is trusted from boot even
    /// before the first synchronisation.
    pub rtc_backed: bool,
    /// Tolerated backwards step (section 6.3: 5 minutes, provisional).
    pub max_rollback: Duration,
}

impl Default for ClockConfig {
    fn default() -> Self {
        Self {
            rtc_backed: false,
            max_rollback: DEFAULT_MAX_ROLLBACK,
        }
    }
}

/// Reliability of the wall clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockStatus {
    /// Tickets may authorize and commands may be evaluated.
    Reliable,
    /// Never synchronised and no backed real-time clock.
    NeverSynchronised,
    /// The clock went back by more than the tolerance; unreliable until the next sync.
    RolledBack,
}

impl ClockStatus {
    /// True for [`ClockStatus::Reliable`].
    #[must_use]
    pub const fn is_reliable(self) -> bool {
        matches!(self, ClockStatus::Reliable)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct ClockFile {
    /// Highest wall time seen, in Unix microseconds.
    high_water_micros: Option<i64>,
    /// At least one synchronisation was reported.
    synchronised_once: bool,
    /// A rollback was detected and no synchronisation happened since.
    rolled_back: bool,
}

/// Tracks clock reliability and persists what must survive a restart.
#[derive(Debug)]
pub struct ClockGuard {
    path: Option<PathBuf>,
    config: ClockConfig,
    state: ClockFile,
    saved_high_water: Option<i64>,
}

impl ClockGuard {
    /// Opens (or creates) the guard stored in `dir/clock.json`.
    pub fn open(dir: &Path, config: ClockConfig) -> Result<Self, PersistError> {
        persist::ensure_dir(dir)?;
        let path = dir.join("clock.json");
        let state: ClockFile = persist::load_json(&path)?.unwrap_or_default();
        Ok(Self {
            saved_high_water: state.high_water_micros,
            path: Some(path),
            config,
            state,
        })
    }

    /// A guard that keeps nothing on disk (tests and tools).
    #[must_use]
    pub fn in_memory(config: ClockConfig) -> Self {
        Self {
            path: None,
            config,
            state: ClockFile::default(),
            saved_high_water: None,
        }
    }

    /// Records an observation of the wall clock and returns the resulting status.
    ///
    /// A time later than the mark moves the mark forward; a time earlier than the mark by more
    /// than the tolerance latches the rollback flag. Write errors are returned after the
    /// in-memory state is updated, so the status is still correct for this process.
    pub fn observe(&mut self, now: &Timestamp) -> Result<ClockStatus, PersistError> {
        let now_us = now.unix_micros();
        let tolerance = i64::try_from(self.config.max_rollback.as_micros()).unwrap_or(i64::MAX);
        let mut dirty = false;
        match self.state.high_water_micros {
            Some(mark) if now_us > mark => {
                self.state.high_water_micros = Some(now_us);
                let saved = self.saved_high_water.unwrap_or(i64::MIN);
                dirty = now_us.saturating_sub(saved) >= PERSIST_STEP_MICROS;
            }
            Some(mark) => {
                if mark.saturating_sub(now_us) > tolerance && !self.state.rolled_back {
                    self.state.rolled_back = true;
                    dirty = true;
                }
            }
            None => {
                self.state.high_water_micros = Some(now_us);
                dirty = true;
            }
        }
        if dirty {
            self.save()?;
        }
        Ok(self.status())
    }

    /// Reports a successful synchronisation at `now`: clears the rollback flag and resets the
    /// mark to `now` (after a sync the time is authoritative, even if it is earlier).
    pub fn mark_synchronised(&mut self, now: &Timestamp) -> Result<ClockStatus, PersistError> {
        self.state.synchronised_once = true;
        self.state.rolled_back = false;
        self.state.high_water_micros = Some(now.unix_micros());
        self.save()?;
        Ok(self.status())
    }

    /// Current status from the last observation.
    #[must_use]
    pub fn status(&self) -> ClockStatus {
        if self.state.rolled_back {
            ClockStatus::RolledBack
        } else if !self.state.synchronised_once && !self.config.rtc_backed {
            ClockStatus::NeverSynchronised
        } else {
            ClockStatus::Reliable
        }
    }

    /// The high-water mark, if any time was observed.
    #[must_use]
    pub fn high_water(&self) -> Option<Timestamp> {
        self.state
            .high_water_micros
            .and_then(|us| Timestamp::from_unix_micros(us).ok())
    }

    fn save(&mut self) -> Result<(), PersistError> {
        if let Some(path) = &self.path {
            persist::save_json(path, &self.state)?;
        }
        self.saved_high_water = self.state.high_water_micros;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persist::test_dir::TestDir;

    fn ts(text: &str) -> Timestamp {
        Timestamp::parse(text).unwrap()
    }

    #[test]
    fn never_synchronised_without_rtc_is_unreliable() {
        let mut guard = ClockGuard::in_memory(ClockConfig::default());
        assert_eq!(
            guard.observe(&ts("2026-03-01T10:00:00Z")).unwrap(),
            ClockStatus::NeverSynchronised
        );
        let mut rtc = ClockGuard::in_memory(ClockConfig {
            rtc_backed: true,
            ..ClockConfig::default()
        });
        assert_eq!(
            rtc.observe(&ts("2026-03-01T10:00:00Z")).unwrap(),
            ClockStatus::Reliable
        );
    }

    #[test]
    fn small_steps_back_are_tolerated_large_ones_latch_until_sync() {
        let mut guard = ClockGuard::in_memory(ClockConfig::default());
        guard
            .mark_synchronised(&ts("2026-03-01T10:00:00Z"))
            .unwrap();
        assert!(guard
            .observe(&ts("2026-03-01T10:10:00Z"))
            .unwrap()
            .is_reliable());
        // 4 min 59 s back: tolerated.
        assert!(guard
            .observe(&ts("2026-03-01T10:05:01Z"))
            .unwrap()
            .is_reliable());
        // Exactly 5 min back: still tolerated ("more than 5 minutes").
        assert!(guard
            .observe(&ts("2026-03-01T10:05:00Z"))
            .unwrap()
            .is_reliable());
        // 5 min 1 s back: rolled back.
        assert_eq!(
            guard.observe(&ts("2026-03-01T10:04:59Z")).unwrap(),
            ClockStatus::RolledBack
        );
        // Moving forward again does not clear it.
        assert_eq!(
            guard.observe(&ts("2026-03-01T11:00:00Z")).unwrap(),
            ClockStatus::RolledBack
        );
        assert!(guard
            .mark_synchronised(&ts("2026-03-01T09:00:00Z"))
            .unwrap()
            .is_reliable());
        assert_eq!(guard.high_water().unwrap(), ts("2026-03-01T09:00:00Z"));
    }

    #[test]
    fn rollback_and_mark_survive_restart() {
        let dir = TestDir::new("clock");
        {
            let mut guard = ClockGuard::open(dir.path(), ClockConfig::default()).unwrap();
            guard
                .mark_synchronised(&ts("2026-03-01T10:00:00Z"))
                .unwrap();
            guard.observe(&ts("2026-03-01T12:00:00Z")).unwrap();
        }
        {
            let mut guard = ClockGuard::open(dir.path(), ClockConfig::default()).unwrap();
            assert_eq!(guard.status(), ClockStatus::Reliable);
            assert_eq!(
                guard.observe(&ts("2026-03-01T11:00:00Z")).unwrap(),
                ClockStatus::RolledBack
            );
        }
        let guard = ClockGuard::open(dir.path(), ClockConfig::default()).unwrap();
        assert_eq!(guard.status(), ClockStatus::RolledBack);
    }
}
