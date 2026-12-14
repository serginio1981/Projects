"""Step bookkeeping of the demonstration and the ``e2e-report.json`` it writes."""

from __future__ import annotations

import json
import os
import platform
import time
import traceback
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass, field
from datetime import UTC, datetime
from pathlib import Path
from typing import Any


class StepFailed(AssertionError):
    """An explicit check of the demonstration failed; the message says what was expected."""


class StepSkipped(Exception):
    """The step cannot run in this environment; the message says why."""


def check(condition: object, message: str) -> None:
    """Assertion with a clear message, independent of ``python -O``."""
    if not condition:
        raise StepFailed(message)


@dataclass
class StepResult:
    name: str
    status: str = "running"
    duration_s: float = 0.0
    details: dict[str, Any] = field(default_factory=dict)
    error: str | None = None


def cpu_model() -> str:
    try:
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    except OSError:
        pass
    return platform.processor() or "unknown"


class Report:
    """Ordered list of steps. A failed step is recorded and the demonstration goes on only where the
    caller says so; a skipped step is never counted as passed."""

    def __init__(self, path: Path) -> None:
        self.path = path
        self.started = time.monotonic()
        self.steps: list[StepResult] = []
        self.measured: dict[str, Any] = {}
        self.environment = {
            "nproc": os.cpu_count(),
            "cpu_model": cpu_model(),
            "platform": platform.platform(),
            "python": platform.python_version(),
            "started_utc": datetime.now(UTC).isoformat(timespec="seconds"),
        }

    @contextmanager
    def step(self, name: str, *, required: bool = True) -> Iterator[StepResult]:
        """Run a step. ``required`` steps re-raise their failure so the caller stops."""
        result = StepResult(name)
        self.steps.append(result)
        print(f"[e2e] {name} ...", flush=True)
        t0 = time.monotonic()
        try:
            yield result
        except StepSkipped as exc:
            result.status, result.error = "skipped", str(exc)
        except Exception as exc:
            result.status = "failed"
            result.error = f"{type(exc).__name__}: {exc}"
            if not isinstance(exc, StepFailed):
                result.details["traceback"] = traceback.format_exc(limit=8)
            if required:
                result.duration_s = round(time.monotonic() - t0, 3)
                print(f"[e2e] {name}: FAILED ({result.duration_s:.1f} s): {result.error}", flush=True)
                raise
        else:
            result.status = "passed"
        finally:
            result.duration_s = round(time.monotonic() - t0, 3)
        mark = {"passed": "ok", "skipped": "SKIPPED", "failed": "FAILED"}[result.status]
        suffix = f": {result.error}" if result.error else ""
        print(f"[e2e] {name}: {mark} ({result.duration_s:.1f} s){suffix}", flush=True)

    def skip(self, name: str, reason: str) -> StepResult:
        """Record a step that was not run, with the reason (it is never counted as passed)."""
        result = StepResult(name, status="skipped", error=reason)
        self.steps.append(result)
        print(f"[e2e] {name}: SKIPPED: {reason}", flush=True)
        return result

    def counts(self) -> dict[str, int]:
        out = {"passed": 0, "failed": 0, "skipped": 0}
        for s in self.steps:
            out[s.status] = out.get(s.status, 0) + 1
        return out

    def write(self, extra: dict[str, Any] | None = None) -> None:
        doc = {
            "notice": "Research prototype, not a medical device. Figures measured in this container, one run.",
            "environment": self.environment,
            "total_duration_s": round(time.monotonic() - self.started, 3),
            "counts": self.counts(),
            "steps": [s.__dict__ for s in self.steps],
            "measured": self.measured,
        }
        if extra:
            doc.update(extra)
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(json.dumps(doc, indent=2, default=str) + "\n", encoding="utf-8")
