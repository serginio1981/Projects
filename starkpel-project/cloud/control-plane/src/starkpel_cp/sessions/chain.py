"""Verification of a session log's hash chain, exactly as ``contracts/specs/session-log.md``
section 7 defines it: a function of the file bytes, independent of the schema. Schema validation is
a second layer (``schema_errors``) that never changes the verdict."""

from __future__ import annotations

import hashlib
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, BinaryIO

from ..contracts import StrictJsonError, strict_json_loads

MAX_LINE_BYTES = 1_048_576
MAX_T_NS = 2**53 - 1
GENESIS = "0" * 64
_READ_CHUNK = 1 << 16


@dataclass
class ChainResult:
    verdict: str  # complete | incomplete | broken | invalid
    records: int = 0
    last_record_sha256: str | None = None
    truncated_tail_bytes: int = 0
    first_broken_seq: int | None = None
    line: int | None = None
    reason: str | None = None
    schema_errors: list[int] = field(default_factory=list)

    def as_dict(self) -> dict[str, Any]:
        return {"verdict": self.verdict, "records": self.records, "last_record_sha256": self.last_record_sha256,
                "truncated_tail_bytes": self.truncated_tail_bytes, "first_broken_seq": self.first_broken_seq,
                "line": self.line, "reason": self.reason, "schema_errors": list(self.schema_errors)}


def _is_int_literal(value: Any) -> bool:
    # json.loads gives int only for integer literals (12.0 and 1.2e1 are float); bool is excluded.
    return isinstance(value, int) and not isinstance(value, bool)


def _lines(stream: BinaryIO) -> Iterator[tuple[bytes, bool, int]]:
    """Yields ``(line, complete, size)``. A line longer than the maximum is yielded truncated to
    the maximum + 1 bytes (enough to fail the length check) with its real size; the remainder of
    such a line is consumed without being kept in memory."""
    buffer = bytearray()
    size = 0
    while True:
        chunk = stream.read(_READ_CHUNK)
        if not chunk:
            break
        start = 0
        while True:
            lf = chunk.find(b"\n", start)
            piece = chunk[start:] if lf < 0 else chunk[start:lf]
            size += len(piece)
            room = MAX_LINE_BYTES + 1 - len(buffer)
            if room > 0:
                buffer += piece[:room]
            if lf < 0:
                break
            yield bytes(buffer), True, size
            buffer.clear()
            size = 0
            start = lf + 1
    if size:
        yield bytes(buffer), False, size


def verify_stream(stream: BinaryIO, *, on_record: Callable[[int, dict[str, Any]], None] | None = None,
                  schema_check: Callable[[dict[str, Any]], bool] | None = None) -> ChainResult:
    """Verify a log read from ``stream``. ``on_record(seq, record)`` is called for every verified
    record, in order; ``schema_check(record)`` returns False for a record that does not validate.
    For each record ``schema_check`` runs before ``on_record`` (the session service relies on it)."""
    total = 0
    complete_lines = 0
    tail = 0
    result: ChainResult | None = None
    prev_hash = GENESIS
    prev_t_ns = -1
    last_kind: str | None = None
    records = 0
    schema_errors: list[int] = []
    for raw, complete, size in _lines(stream):
        total += size + (1 if complete else 0)
        if not complete:
            tail = size
            continue
        n = complete_lines
        complete_lines += 1
        if result is not None:
            continue  # the verdict is decided; keep reading only to account for the tail
        if last_kind == "session_end":
            result = ChainResult("invalid", line=n, reason="record_after_session_end")
            continue
        if size > MAX_LINE_BYTES:
            result = ChainResult("invalid", line=n, reason="line_too_long")
            continue
        try:
            record = strict_json_loads(raw)
        except StrictJsonError:
            record = None
        if not isinstance(record, dict):
            result = ChainResult("invalid", line=n, reason="not_json")
            continue
        seq = record.get("seq")
        if not _is_int_literal(seq) or seq != n:
            result = ChainResult("invalid", line=n, reason="seq")
            continue
        t_ns = record.get("t_ns")
        if not _is_int_literal(t_ns) or not 0 <= t_ns <= MAX_T_NS or t_ns < prev_t_ns:
            result = ChainResult("invalid", line=n, reason="t_ns")
            continue
        if n == 0 and record.get("kind") != "session_start":
            result = ChainResult("invalid", line=n, reason="first_not_session_start")
            continue
        if not isinstance(record.get("prev"), str) or record["prev"] != prev_hash:
            result = ChainResult("broken", first_broken_seq=n)
            continue
        prev_hash = hashlib.sha256(raw).hexdigest()
        prev_t_ns = t_ns
        kind = record.get("kind")
        last_kind = kind if isinstance(kind, str) else None
        records += 1
        if schema_check is not None and not schema_check(record):
            schema_errors.append(n)
        if on_record is not None:
            on_record(n, record)
    if total == 0:
        return ChainResult("invalid", reason="empty_file")
    if complete_lines == 0:
        return ChainResult("invalid", reason="no_complete_record", truncated_tail_bytes=tail)
    if result is None:
        verdict = "complete" if last_kind == "session_end" and tail == 0 else "incomplete"
        result = ChainResult(verdict)
    result.records = records
    result.last_record_sha256 = prev_hash if records else None
    result.truncated_tail_bytes = tail
    result.schema_errors = schema_errors
    return result


def verify_bytes(content: bytes, **kwargs: Any) -> ChainResult:
    import io

    return verify_stream(io.BytesIO(content), **kwargs)


def verify_file(path: Path, **kwargs: Any) -> ChainResult:
    with path.open("rb") as handle:
        return verify_stream(handle, **kwargs)
