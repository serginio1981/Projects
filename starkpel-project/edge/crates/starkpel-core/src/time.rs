//! Time: the monotonic clock of the edge runtime and RFC 3339 wall-clock instants.
//!
//! - [`MonoNs`] is the time base of every `t_ns` / `t_capture_ns` in the contracts: nanoseconds
//!   of a monotonic clock since the runtime started
//!   (`contracts/specs/coordinate-frames.md`, section 6).
//! - [`Timestamp`] is a wall-clock instant written as RFC 3339 in UTC with the `Z` suffix
//!   (`common.rfc3339_utc`). Timestamps compare as **instants**, never as text.
//!
//! Both kinds of clock are injected ([`Clock`], [`WallClock`]) so that tests are deterministic.

use std::fmt;
use std::ops::{Add, Sub};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::error::MAX_SAFE_INTEGER;

/// Nanoseconds of the runtime's monotonic clock since the runtime started.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct MonoNs(pub u64);

impl MonoNs {
    /// The instant the runtime started.
    pub const ZERO: MonoNs = MonoNs(0);
    /// Largest value a contract may carry (2^53 - 1 ns, about 104 days of uptime).
    pub const MAX_CONTRACT: MonoNs = MonoNs(MAX_SAFE_INTEGER);

    /// Builds an instant from whole milliseconds (saturating).
    #[must_use]
    pub const fn from_millis(ms: u64) -> Self {
        MonoNs(ms.saturating_mul(1_000_000))
    }

    /// Builds an instant from whole microseconds (saturating).
    #[must_use]
    pub const fn from_micros(us: u64) -> Self {
        MonoNs(us.saturating_mul(1_000))
    }

    /// Nanoseconds since the runtime started.
    #[must_use]
    pub const fn as_nanos(self) -> u64 {
        self.0
    }

    /// Seconds since the runtime started, as a floating-point number (for display and metrics).
    #[must_use]
    pub fn as_secs_f64(self) -> f64 {
        self.0 as f64 * 1e-9
    }

    /// True when the value can be written in a contract (at most 2^53 - 1).
    #[must_use]
    pub const fn is_contract_safe(self) -> bool {
        self.0 <= MAX_SAFE_INTEGER
    }

    /// Time elapsed since `earlier`; zero when `earlier` is not earlier.
    #[must_use]
    pub const fn saturating_since(self, earlier: MonoNs) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(earlier.0))
    }

    /// Adds nanoseconds, saturating at `u64::MAX`.
    #[must_use]
    pub const fn saturating_add_nanos(self, ns: u64) -> MonoNs {
        MonoNs(self.0.saturating_add(ns))
    }
}

impl Add<Duration> for MonoNs {
    type Output = MonoNs;

    /// Saturating addition.
    fn add(self, rhs: Duration) -> MonoNs {
        let ns = u64::try_from(rhs.as_nanos()).unwrap_or(u64::MAX);
        self.saturating_add_nanos(ns)
    }
}

impl Sub<MonoNs> for MonoNs {
    type Output = Duration;

    /// Saturating difference (see [`MonoNs::saturating_since`]).
    fn sub(self, rhs: MonoNs) -> Duration {
        self.saturating_since(rhs)
    }
}

impl fmt::Display for MonoNs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}ns", self.0)
    }
}

/// A source of monotonic time.
pub trait Clock: Send + Sync {
    /// Current instant. Successive calls never go backwards.
    fn now(&self) -> MonoNs;
}

impl<C: Clock + ?Sized> Clock for Arc<C> {
    fn now(&self) -> MonoNs {
        (**self).now()
    }
}

impl<C: Clock + ?Sized> Clock for &C {
    fn now(&self) -> MonoNs {
        (**self).now()
    }
}

/// Monotonic clock backed by [`std::time::Instant`]; zero is the moment it was created.
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    /// Creates a clock whose zero is now.
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> MonoNs {
        let ns = self.origin.elapsed().as_nanos();
        MonoNs(u64::try_from(ns).unwrap_or(u64::MAX))
    }
}

/// Clock moved by hand, for deterministic tests. Shareable between threads behind an `Arc`.
#[derive(Debug, Default)]
pub struct ManualClock {
    now_ns: AtomicU64,
}

impl ManualClock {
    /// Creates a clock stopped at `start`.
    #[must_use]
    pub fn new(start: MonoNs) -> Self {
        Self {
            now_ns: AtomicU64::new(start.0),
        }
    }

    /// Moves the clock forward by `delta` and returns the new instant.
    pub fn advance(&self, delta: Duration) -> MonoNs {
        let ns = u64::try_from(delta.as_nanos()).unwrap_or(u64::MAX);
        self.advance_nanos(ns)
    }

    /// Moves the clock forward by `ns` nanoseconds (saturating) and returns the new instant.
    pub fn advance_nanos(&self, ns: u64) -> MonoNs {
        let mut current = self.now_ns.load(Ordering::SeqCst);
        loop {
            let next = current.saturating_add(ns);
            match self
                .now_ns
                .compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return MonoNs(next),
                Err(actual) => current = actual,
            }
        }
    }

    /// Moves the clock to `t` if `t` is later than the current instant; a monotonic clock never
    /// goes back, so an earlier `t` is ignored. Returns the resulting instant.
    pub fn set(&self, t: MonoNs) -> MonoNs {
        MonoNs(self.now_ns.fetch_max(t.0, Ordering::SeqCst).max(t.0))
    }
}

impl Clock for ManualClock {
    fn now(&self) -> MonoNs {
        MonoNs(self.now_ns.load(Ordering::SeqCst))
    }
}

/// Why a string is not a valid `common.rfc3339_utc` timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum TimestampError {
    /// The text does not have the form `YYYY-MM-DDTHH:MM:SS[.fraction]Z`.
    #[error("timestamp must look like 2026-01-15T14:30:00Z (UTC, `Z` suffix, up to 9 fractional digits)")]
    Format,
    /// The text has the right form but names a date that does not exist (30 February…).
    #[error("timestamp names a date that does not exist in the calendar")]
    NonexistentDate,
    /// The instant cannot be written with a four-digit year.
    #[error("instant is outside the years 0000..=9999")]
    OutOfRange,
}

/// A wall-clock instant in UTC, as carried by `*_at`, `ts`, `not_before` and `not_after`.
///
/// The original text is kept so that a document read and written back is unchanged, but
/// equality, ordering and hashing use the **instant**: `2026-01-15T14:30:00Z` equals
/// `2026-01-15T14:30:00.000Z`.
#[derive(Debug, Clone)]
pub struct Timestamp {
    text: String,
    instant: DateTime<Utc>,
}

fn two_digits(b: &[u8]) -> Option<u32> {
    match b {
        [a @ b'0'..=b'9', c @ b'0'..=b'9'] => Some(u32::from(a - b'0') * 10 + u32::from(c - b'0')),
        _ => None,
    }
}

impl Timestamp {
    /// Parses a `common.rfc3339_utc` string and checks that the date exists.
    pub fn parse(text: &str) -> Result<Self, TimestampError> {
        let b = text.as_bytes();
        // Shortest form is 20 bytes; the longest has nine fractional digits (30 bytes).
        if !(20..=30).contains(&b.len())
            || b[4] != b'-'
            || b[7] != b'-'
            || b[10] != b'T'
            || b[13] != b':'
            || b[16] != b':'
            || b[b.len() - 1] != b'Z'
        {
            return Err(TimestampError::Format);
        }
        let year = b[..4].iter().try_fold(0i32, |acc, d| {
            d.is_ascii_digit().then(|| acc * 10 + i32::from(d - b'0'))
        });
        let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
            year,
            two_digits(&b[5..7]),
            two_digits(&b[8..10]),
            two_digits(&b[11..13]),
            two_digits(&b[14..16]),
            two_digits(&b[17..19]),
        ) else {
            return Err(TimestampError::Format);
        };
        let fraction = &b[19..b.len() - 1];
        let nanos = match fraction.split_first() {
            None => 0u32,
            Some((b'.', digits)) if !digits.is_empty() && digits.len() <= 9 => {
                let mut value = 0u32;
                for d in digits {
                    if !d.is_ascii_digit() {
                        return Err(TimestampError::Format);
                    }
                    value = value * 10 + u32::from(d - b'0');
                }
                value * 10u32.pow(9 - digits.len() as u32)
            }
            Some(_) => return Err(TimestampError::Format),
        };
        // The schema pattern: month 01-12, day 01-31, hour 00-23, minute and second 00-59
        // (no leap second). Anything outside is a format error, not a calendar error.
        if !(1..=12).contains(&month)
            || !(1..=31).contains(&day)
            || hour > 23
            || minute > 59
            || second > 59
        {
            return Err(TimestampError::Format);
        }
        let instant = NaiveDate::from_ymd_opt(year, month, day)
            .and_then(|d| d.and_hms_nano_opt(hour, minute, second, nanos))
            .ok_or(TimestampError::NonexistentDate)?
            .and_utc();
        Ok(Self {
            text: text.to_owned(),
            instant,
        })
    }

    /// Builds a timestamp from an instant.
    ///
    /// The text has no fraction when the instant falls on a whole second, three digits when it
    /// falls on a whole millisecond and six otherwise (the instant is truncated to
    /// microseconds, the most a contract emitter may write).
    pub fn from_datetime(instant: DateTime<Utc>) -> Result<Self, TimestampError> {
        if !(0..=9999).contains(&instant.year()) {
            return Err(TimestampError::OutOfRange);
        }
        let micros = instant.nanosecond().min(999_999_999) / 1_000;
        // `with_nanosecond` only fails for values above 1_999_999_999.
        let instant = instant
            .with_nanosecond(micros * 1_000)
            .ok_or(TimestampError::OutOfRange)?;
        let base = instant.format("%Y-%m-%dT%H:%M:%S");
        let text = if micros == 0 {
            format!("{base}Z")
        } else if micros.is_multiple_of(1_000) {
            format!("{base}.{:03}Z", micros / 1_000)
        } else {
            format!("{base}.{micros:06}Z")
        };
        Ok(Self { text, instant })
    }

    /// Builds a timestamp from microseconds since the Unix epoch.
    pub fn from_unix_micros(micros: i64) -> Result<Self, TimestampError> {
        DateTime::<Utc>::from_timestamp_micros(micros)
            .ok_or(TimestampError::OutOfRange)
            .and_then(Self::from_datetime)
    }

    /// The text as it was read (or as [`Timestamp::from_datetime`] wrote it).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The instant.
    #[must_use]
    pub fn instant(&self) -> DateTime<Utc> {
        self.instant
    }

    /// Microseconds since the Unix epoch (fractions below a microsecond are truncated).
    #[must_use]
    pub fn unix_micros(&self) -> i64 {
        self.instant.timestamp_micros()
    }
}

impl PartialEq for Timestamp {
    fn eq(&self, other: &Self) -> bool {
        self.instant == other.instant
    }
}

impl Eq for Timestamp {}

impl PartialOrd for Timestamp {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Timestamp {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.instant.cmp(&other.instant)
    }
}

impl std::hash::Hash for Timestamp {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.instant.hash(state);
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::str::FromStr for Timestamp {
    type Err = TimestampError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for Timestamp {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text)
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Timestamp::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// A source of wall-clock time (UTC). Injected wherever validity windows are evaluated.
pub trait WallClock: Send + Sync {
    /// Current wall-clock instant.
    fn now_utc(&self) -> Timestamp;
}

impl<C: WallClock + ?Sized> WallClock for Arc<C> {
    fn now_utc(&self) -> Timestamp {
        (**self).now_utc()
    }
}

/// Wall clock of the operating system.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemWallClock;

impl WallClock for SystemWallClock {
    fn now_utc(&self) -> Timestamp {
        // The system clock is within years 0000..=9999 on any machine this runs on; if it is
        // not, fall back to the Unix epoch rather than panic. At the epoch no ticket is valid
        // yet (`not_before` is later), but nothing has expired either (an OTA manifest, a
        // command request): whether the clock can be trusted at all is decided by the caller
        // (`specs/signed-documents.md`, section 6.3), not here.
        Timestamp::from_datetime(Utc::now()).unwrap_or_else(|_| Timestamp {
            text: "1970-01-01T00:00:00Z".to_owned(),
            instant: DateTime::<Utc>::UNIX_EPOCH,
        })
    }
}

/// Wall clock set by hand, for deterministic tests.
#[derive(Debug)]
pub struct ManualWallClock {
    unix_micros: AtomicI64,
}

impl ManualWallClock {
    /// Creates a clock stopped at `now`.
    #[must_use]
    pub fn new(now: &Timestamp) -> Self {
        Self {
            unix_micros: AtomicI64::new(now.unix_micros()),
        }
    }

    /// Sets the clock (wall clocks may go back).
    pub fn set(&self, now: &Timestamp) {
        self.unix_micros.store(now.unix_micros(), Ordering::SeqCst);
    }

    /// Moves the clock forward by `delta`.
    pub fn advance(&self, delta: Duration) {
        let micros = i64::try_from(delta.as_micros()).unwrap_or(i64::MAX);
        // `fetch_add` wraps on overflow; a test clock never gets near i64::MAX microseconds.
        self.unix_micros.fetch_add(micros, Ordering::SeqCst);
    }
}

impl WallClock for ManualWallClock {
    fn now_utc(&self) -> Timestamp {
        let micros = self.unix_micros.load(Ordering::SeqCst);
        // Values come from `Timestamp::unix_micros`, so they convert back; a test that pushes
        // the clock past year 9999 gets the Unix epoch.
        Timestamp::from_unix_micros(micros).unwrap_or_else(|_| Timestamp {
            text: "1970-01-01T00:00:00Z".to_owned(),
            instant: DateTime::<Utc>::UNIX_EPOCH,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_arithmetic_saturates() {
        let t = MonoNs::from_millis(1_500);
        assert_eq!(t.as_nanos(), 1_500_000_000);
        assert_eq!((t + Duration::from_millis(500)).as_nanos(), 2_000_000_000);
        assert_eq!(t - MonoNs::from_millis(1_000), Duration::from_millis(500));
        assert_eq!(MonoNs::from_millis(1) - t, Duration::ZERO);
        assert_eq!(MonoNs(u64::MAX) + Duration::from_secs(1), MonoNs(u64::MAX));
        assert!(MonoNs::MAX_CONTRACT.is_contract_safe());
        assert!(!MonoNs(MonoNs::MAX_CONTRACT.0 + 1).is_contract_safe());
        assert_eq!(serde_json::to_string(&t).unwrap(), "1500000000");
        assert_eq!(serde_json::from_str::<MonoNs>("42").unwrap(), MonoNs(42));
    }

    #[test]
    fn system_clock_is_monotonic() {
        let clock = SystemClock::new();
        let mut last = clock.now();
        for _ in 0..1_000 {
            let now = clock.now();
            assert!(now >= last);
            last = now;
        }
    }

    #[test]
    fn manual_clock_only_moves_forward() {
        let clock = Arc::new(ManualClock::new(MonoNs(10)));
        assert_eq!(clock.now(), MonoNs(10));
        assert_eq!(clock.advance(Duration::from_nanos(5)), MonoNs(15));
        assert_eq!(clock.set(MonoNs(7)), MonoNs(15), "going back is ignored");
        assert_eq!(clock.set(MonoNs(100)), MonoNs(100));
        assert_eq!(clock.advance_nanos(u64::MAX), MonoNs(u64::MAX));
        // Usable through the trait object and through Arc.
        let dynamic: Arc<dyn Clock> = clock.clone();
        assert_eq!(dynamic.now(), MonoNs(u64::MAX));
    }

    #[test]
    fn timestamp_accepts_the_contract_forms() {
        for text in [
            "2026-01-15T14:30:00Z",
            "2026-01-15T14:30:00.5Z",
            "2026-01-15T14:30:00.123456789Z",
            "2024-02-29T23:59:59Z",
            "0000-01-01T00:00:00Z",
            "9999-12-31T23:59:59.999999999Z",
        ] {
            let t = Timestamp::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
            assert_eq!(t.as_str(), text);
            assert_eq!(serde_json::to_string(&t).unwrap(), format!("\"{text}\""));
        }
    }

    #[test]
    fn timestamp_rejects_other_forms() {
        for text in [
            "2026-01-15T14:30:00+00:00",
            "2026-01-15T14:30:00",
            "2026-01-15 14:30:00Z",
            "2026-01-15T14:30:00z",
            "2026-01-15t14:30:00Z",
            "2026-01-15T14:30:00.Z",
            "2026-01-15T14:30:00.1234567890Z",
            "2026-01-15T14:30:60Z",
            "2026-01-15T24:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-00-10T00:00:00Z",
            "2026-01-00T00:00:00Z",
            "2026-01-32T00:00:00Z",
            "2026-01-15T14:30:00Z\n",
            " 2026-01-15T14:30:00Z",
            "26-01-15T14:30:00Z",
            "2026-1-15T14:30:00Z",
            "2026-01-15T14:30:00,5Z",
            "２０２６-01-15T14:30:00Z",
            "",
        ] {
            assert_eq!(
                Timestamp::parse(text),
                Err(TimestampError::Format),
                "{text:?}"
            );
        }
    }

    #[test]
    fn timestamp_rejects_dates_that_do_not_exist() {
        for text in [
            "2026-02-30T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "2025-02-29T12:00:00Z",
            "1900-02-29T12:00:00Z",
        ] {
            assert_eq!(
                Timestamp::parse(text),
                Err(TimestampError::NonexistentDate),
                "{text}"
            );
        }
        assert!(serde_json::from_str::<Timestamp>("\"2026-02-30T00:00:00Z\"").is_err());
    }

    #[test]
    fn timestamps_compare_as_instants() {
        let a = Timestamp::parse("2026-01-15T14:30:00Z").unwrap();
        let b = Timestamp::parse("2026-01-15T14:30:00.000Z").unwrap();
        let c = Timestamp::parse("2026-01-15T14:30:00.5Z").unwrap();
        let d = Timestamp::parse("2026-01-15T14:30:01Z").unwrap();
        assert_eq!(a, b);
        assert!(a < c && c < d);
        // Lexicographic order would put "…:00.5Z" before "…:00Z" (since '.' < 'Z'): instants do not.
        assert!(c.as_str() < a.as_str());
        assert!(c > a);
    }

    #[test]
    fn timestamp_formatting_from_instants() {
        let whole = Timestamp::from_unix_micros(1_768_487_400_000_000).unwrap();
        assert_eq!(whole.as_str(), "2026-01-15T14:30:00Z");
        let millis = Timestamp::from_unix_micros(1_768_487_400_250_000).unwrap();
        assert_eq!(millis.as_str(), "2026-01-15T14:30:00.250Z");
        let micros = Timestamp::from_unix_micros(1_768_487_400_000_001).unwrap();
        assert_eq!(micros.as_str(), "2026-01-15T14:30:00.000001Z");
        for t in [&whole, &millis, &micros] {
            assert_eq!(&Timestamp::parse(t.as_str()).unwrap(), t);
            assert_eq!(
                Timestamp::from_unix_micros(t.unix_micros())
                    .unwrap()
                    .as_str(),
                t.as_str()
            );
        }
        // Year 10000 cannot be written with four digits.
        assert_eq!(
            Timestamp::from_unix_micros(253_402_300_800_000_000),
            Err(TimestampError::OutOfRange)
        );
    }

    #[test]
    fn manual_wall_clock() {
        let start = Timestamp::parse("2026-01-15T14:30:00Z").unwrap();
        let clock = ManualWallClock::new(&start);
        assert_eq!(clock.now_utc(), start);
        clock.advance(Duration::from_secs(90));
        assert_eq!(clock.now_utc().as_str(), "2026-01-15T14:31:30Z");
        clock.set(&start);
        assert_eq!(clock.now_utc(), start);
        // The system clock produces a well-formed timestamp.
        let now = SystemWallClock.now_utc();
        assert_eq!(Timestamp::parse(now.as_str()).unwrap(), now);
    }
}
