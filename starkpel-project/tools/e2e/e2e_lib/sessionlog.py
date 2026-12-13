"""Session-log verifier of ``contracts/specs/session-log.md`` section 7, written for the demonstration
(independent of the runtime and of ``contracts/tools/validate.py``; the tests run it on the contract
vectors)."""

from __future__ import annotations

import hashlib
import json
from dataclasses import dataclass, field
from typing import Any

GENESIS = "0" * 64
MAX_LINE = 1_048_576
MAX_SAFE_INTEGER = (1 << 53) - 1


class _Duplicate(ValueError):
    pass


def _pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for key, value in pairs:
        if key in out:
            raise _Duplicate(key)
        out[key] = value
    return out


def _constant(name: str) -> Any:
    raise ValueError(f"{name} is not JSON")


def strict_loads(raw: bytes) -> Any:
    return json.loads(raw.decode("utf-8"), object_pairs_hook=_pairs, parse_constant=_constant)


@dataclass
class ChainResult:
    verdict: str = "invalid"
    records: int = 0
    last_record_sha256: str | None = None
    truncated_tail_bytes: int = 0
    first_broken_seq: int | None = None
    line: int | None = None
    reason: str | None = None
    parsed: list[dict[str, Any]] = field(default_factory=list)

    def summary(self) -> dict[str, Any]:
        return {k: getattr(self, k) for k in ("verdict", "records", "last_record_sha256", "truncated_tail_bytes",
                                              "first_broken_seq", "line", "reason")}


def verify_chain(data: bytes) -> ChainResult:
    """Verdict ``complete`` | ``incomplete`` | ``broken`` | ``invalid``; the first failing check decides."""
    res = ChainResult()
    if not data:
        res.reason = "empty_file"
        return res
    lines = data.split(b"\n")
    tail = lines.pop()
    res.truncated_tail_bytes = len(tail)
    if not lines:
        res.reason = "no_complete_record"
        return res
    prev, last_t, ended = GENESIS, 0, False

    def bad(reason: str, n: int) -> ChainResult:
        res.verdict, res.reason, res.line = "invalid", reason, n
        return res

    for n, line in enumerate(lines):
        if ended:
            return bad("record_after_session_end", n)
        if len(line) > MAX_LINE:
            return bad("line_too_long", n)
        try:
            record = strict_loads(line)
        except ValueError:
            return bad("not_json", n)
        if not isinstance(record, dict):
            return bad("not_json", n)
        seq = record.get("seq")
        if type(seq) is not int or seq != n:
            return bad("seq", n)
        t_ns = record.get("t_ns")
        if type(t_ns) is not int or not 0 <= t_ns <= MAX_SAFE_INTEGER or t_ns < last_t:
            return bad("t_ns", n)
        if n == 0 and record.get("kind") != "session_start":
            return bad("first_not_session_start", n)
        if record.get("prev") != prev:
            res.verdict, res.first_broken_seq = "broken", n
            return res
        last_t = t_ns
        prev = hashlib.sha256(line).hexdigest()
        res.parsed.append(record)
        res.records = n + 1
        res.last_record_sha256 = prev
        ended = record.get("kind") == "session_end"
    res.verdict = "complete" if ended and not tail else "incomplete"
    return res
