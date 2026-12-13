"""Injectable clock and timestamp formatting."""

from __future__ import annotations

from datetime import UTC, datetime, timedelta
from typing import Protocol


class Clock(Protocol):
    """Source of the current time (timezone-aware UTC)."""

    def now(self) -> datetime: ...


class SystemClock:
    """Wall clock of the host."""

    def now(self) -> datetime:
        return datetime.now(UTC)


class ManualClock:
    """Clock under test control."""

    def __init__(self, start: datetime) -> None:
        if start.tzinfo is None:
            raise ValueError("ManualClock needs a timezone-aware start time")
        self._now = start.astimezone(UTC)

    def now(self) -> datetime:
        return self._now

    def advance(self, delta: timedelta) -> None:
        self._now += delta


def rfc3339(value: datetime) -> str:
    """RFC 3339 UTC with microseconds and the literal ``Z`` (contracts ``rfc3339_utc``)."""
    if value.tzinfo is None:
        raise ValueError("naive datetime")
    return value.astimezone(UTC).strftime("%Y-%m-%dT%H:%M:%S.%fZ")


def parse_rfc3339_utc(text: str) -> datetime:
    """Parse a contract ``rfc3339_utc`` value (literal ``Z``, 0 to 9 fractional digits) as an instant.

    Raises ``ValueError`` for dates that do not exist in the calendar. Digits beyond microseconds
    are truncated (Python datetimes have microsecond resolution).
    """
    if not isinstance(text, str) or not text.endswith("Z") or "T" not in text:
        raise ValueError("not an RFC 3339 UTC timestamp")
    main, _, frac = text[:-1].partition(".")
    if frac and (not frac.isdigit() or len(frac) > 9):
        raise ValueError("bad fractional seconds")
    base = datetime.strptime(main, "%Y-%m-%dT%H:%M:%S").replace(tzinfo=UTC)
    micros = int((frac + "000000")[:6]) if frac else 0
    return base + timedelta(microseconds=micros)
