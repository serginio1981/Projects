"""Reception, verification and index of session logs (UC-31, UC-32, UC-33; ``docs/09-nube.md``
section 4.3).

Policy on the chain verdict (``contracts/specs/session-log.md`` section 7):

- ``broken`` or ``invalid``: rejected (422), **not stored**; the refusal is audited with the verdict
  and the position in a transaction of its own. The device keeps its copy.
- ``incomplete``: stored and indexed as ``verified_incomplete`` (accepted, flagged).
- ``complete``: stored; ``verified`` when it matches the ``session_ended`` anchor, ``discrepant``
  when it does not, ``awaiting_anchor`` while the anchor has not arrived.
- Records with schema errors, or a ``log_format`` other than 1: the file is stored but not
  interpreted (no index fields, no plan summary).
- The log must belong to the uploading device: ``session_start.data.device`` equal to the token's
  tenant and device, and ``session_id`` equal to the path. Otherwise it is rejected.
- ``ticket_id`` null or ``case_signature_verified`` false: a development session; indexed,
  flagged and audited.
- Idempotent by ``session_id``: the same bytes return the original result; other bytes are 409.
"""

from __future__ import annotations

import hashlib
import logging
from collections.abc import Iterator, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..context import TenantContext
from ..contracts import ContractSchemas
from ..errors import ApiProblem, conflict, not_found, unprocessable
from ..storage.base import ObjectNotFoundError
from ..tenancy.repository import TenantRepository
from .chain import ChainResult, verify_file
from .models import SessionIndex
from .schemas import ChainVerdictOut, SessionOut
from .summary import PlanSummaryBuilder

log = logging.getLogger("starkpel_cp.sessions")
MEDIA_TYPES = ("application/x-ndjson", "application/jsonl")


def storage_key(tenant_id: str, session_id: str) -> str:
    return f"tenants/{tenant_id}/sessions/{session_id}/log.jsonl"


def get_session(repo: TenantRepository, session_id: str, *, with_file: bool = False) -> SessionIndex:
    row = repo.one_or_none(SessionIndex, SessionIndex.session_id == session_id)
    if row is None or row.status == "deleted" or (with_file and row.storage_key is None):
        raise not_found("session")
    return row


@dataclass
class UploadResult:
    session: SessionIndex
    chain: ChainResult
    created: bool


def _chain_of(row: SessionIndex) -> ChainResult:
    return ChainResult(row.verdict or "", records=row.records or 0, last_record_sha256=row.last_record_sha256,
                       truncated_tail_bytes=row.truncated_tail_bytes or 0,
                       schema_errors=list(row.schema_errors or []))


def _refuse(ctx: TenantContext, session_id: str, detail: str, problem: ApiProblem) -> ApiProblem:
    """The refusal itself is audited by the generic problem handler (``session.upload``, outcome
    ``rejected``, code = the problem code); the detail (e.g. the first broken seq) goes to the log."""
    log.info("session log refused: tenant=%s device=%s session=%s detail=%s request_id=%s", ctx.tenant_id,
             ctx.principal.subject, session_id, detail, ctx.request_id)
    return problem


def _anchor_status(row: SessionIndex) -> str:
    if row.anchor_last_record_sha256 is None:
        return "pending"
    if row.verdict is None:
        return "pending"
    same = (row.anchor_last_record_sha256 == row.last_record_sha256 and row.anchor_record_count == row.records)
    return "matched" if same else "mismatch"


def _ticket_matches(ctx: TenantContext, start: dict[str, Any], device_id: str) -> bool:
    """The ``ticket_id`` of the log names a ticket of this tenant issued for this device and for the
    same bundle the log declares (case, version and manifest)."""
    from ..tickets.models import Ticket

    ticket_id = start.get("ticket_id")
    if not isinstance(ticket_id, str):
        return False  # a header that does not validate may hold any JSON value here
    ticket = ctx.repo.one_or_none(Ticket, Ticket.ticket_id == ticket_id)
    case = start.get("case")
    if ticket is None or not isinstance(case, dict):
        return False
    return (ticket.device_id == device_id and ticket.case_id == case.get("case_id")
            and ticket.case_version == case.get("case_version")
            and ticket.manifest_sha256 == case.get("manifest_sha256"))


class _SchemaGate:
    """Validates each verified record once and feeds the plan summary builder, telling it whether
    the record validated (``verify_stream`` calls ``schema_check`` before ``on_record`` for the same
    record): a record that does not validate is never interpreted."""

    def __init__(self, schemas: ContractSchemas, builder: PlanSummaryBuilder) -> None:
        self._schemas = schemas
        self._builder = builder
        self._valid = False

    def check(self, record: dict[str, Any]) -> bool:
        self._valid = self._schemas.first_issue("session-log-record", record) is None
        return self._valid

    def feed(self, seq: int, record: dict[str, Any]) -> None:
        self._builder.add(seq, record, valid=self._valid)
        self._valid = False


def _settle_status(row: SessionIndex) -> None:
    row.anchor_status = _anchor_status(row)
    if row.verdict is None:
        row.status = "announced"
    elif row.verdict == "incomplete":
        row.status = "verified_incomplete"
    elif row.anchor_status == "matched":
        row.status = "verified"
    elif row.anchor_status == "mismatch":
        row.status = "discrepant"
    else:
        row.status = "awaiting_anchor"


def upload(ctx: TenantContext, session_id: str, path: Path, size: int, sha256: str) -> UploadResult:
    device_id = ctx.principal.subject
    existing = ctx.repo.one_or_none(SessionIndex, SessionIndex.session_id == session_id)
    if existing is not None and existing.device_id != device_id:
        raise _refuse(ctx, session_id, "session_of_other_device",
                      conflict("session_conflict", "this session_id belongs to another device"))
    if existing is not None and existing.log_sha256 is not None:
        if existing.log_sha256 == sha256:
            return UploadResult(existing, _chain_of(existing), False)
        raise _refuse(ctx, session_id, "different_bytes",
                      conflict("session_conflict", "a different log was already received for this session_id"))

    builder = PlanSummaryBuilder()
    gate = _SchemaGate(ctx.container.schemas, builder)
    chain = verify_file(path, on_record=gate.feed, schema_check=gate.check)
    if chain.verdict == "broken":
        raise _refuse(ctx, session_id, f"log_broken.{chain.first_broken_seq}",
                      unprocessable("log_broken", f"hash chain broken at seq {chain.first_broken_seq}",
                                    chain=chain.as_dict()))
    if chain.verdict == "invalid":
        where = "" if chain.line is None else f".{chain.line}"
        raise _refuse(ctx, session_id, f"log_invalid.{chain.reason}{where}",
                      unprocessable("log_invalid", f"not a valid session log ({chain.reason})", chain=chain.as_dict()))
    start = builder.start or {}
    if start.get("session_id") != session_id:
        raise _refuse(ctx, session_id, "session_id_mismatch",
                      unprocessable("session_id_mismatch", "session_start.session_id differs from the path"))
    declared = start.get("device")
    flags: list[str] = []
    if isinstance(declared, dict):
        if declared.get("tenant_id") != ctx.tenant_id or declared.get("device_id") != device_id:
            raise _refuse(ctx, session_id, "log_of_other_device",
                          unprocessable("log_device_mismatch", "the log was produced by another device"))
    else:
        flags.append("no_device_identity")
    interpreted = not chain.schema_errors and start.get("log_format") == 1
    if not interpreted:
        flags.append("schema_errors" if chain.schema_errors else "unknown_format")
    development = start.get("ticket_id") is None or start.get("case_signature_verified") is not True
    if start.get("ticket_id") is not None and not _ticket_matches(ctx, start, device_id):
        flags.append("ticket_unrecognised")  # not a ticket this tenant issued for this device and case
        development = True
    if development:
        flags.append("development_session")
    flags.extend(builder.structure_flags)

    key = storage_key(ctx.tenant_id, session_id)
    ctx.container.storage.put_file(key, path)
    now = ctx.now()
    row = existing or ctx.repo.add(SessionIndex(session_id=session_id, device_id=device_id, status="announced",
                                                anchor_status="pending", created_at=now))
    row.log_sha256 = sha256
    row.log_bytes = size
    row.storage_key = key
    row.verdict = chain.verdict
    row.records = chain.records
    row.last_record_sha256 = chain.last_record_sha256
    row.truncated_tail_bytes = chain.truncated_tail_bytes
    row.schema_errors = list(chain.schema_errors)
    row.interpreted = interpreted
    row.development = development
    row.flags = flags
    row.uploaded_at = now
    if interpreted:
        for name, value in builder.index_fields().items():
            setattr(row, name, value)
        row.summary = builder.summary(session_id, chain.verdict, development=development)
    _settle_status(row)
    ctx.session.flush()
    ctx.audit("session.upload", "session", session_id, code=row.status)
    if development:
        ctx.audit("session.development", "session", session_id, code="development_session")
    return UploadResult(row, chain, True)


def record_anchor(ctx: TenantContext, device_id: str, event: dict[str, Any]) -> None:
    """``session_ended`` of a device: the external anchor of its log (record count and hash of the
    last line). It may arrive before or after the file."""
    session_id = event["session_id"]
    row = ctx.repo.one_or_none(SessionIndex, SessionIndex.session_id == session_id)
    if row is None:
        row = ctx.repo.add(SessionIndex(session_id=session_id, device_id=device_id, status="announced",
                                        anchor_status="pending", created_at=ctx.now(), flags=[]))
    elif row.device_id != device_id or row.anchor_event_id is not None:
        return  # another device's session, or an anchor already taken: the first one stands
    row.anchor_event_id = event["event_id"]
    row.anchor_record_count = event["record_count"]
    row.anchor_last_record_sha256 = event["last_record_sha256"]
    before = row.status
    _settle_status(row)
    ctx.session.flush()
    if row.status != before:
        ctx.audit("session.anchor", "session", session_id, code=row.status)


def page(repo: TenantRepository, filters: dict[str, Any], after: int | None,
         limit: int) -> tuple[Sequence[SessionIndex], int | None]:
    criteria = [SessionIndex.status != "deleted"]
    for name in ("device_id", "case_id", "status", "ticket_id"):
        if filters.get(name) is not None:
            criteria.append(getattr(SessionIndex, name) == filters[name])
    return repo.page(SessionIndex, *criteria, after=after, limit=limit, id_column=SessionIndex.id)


def open_log(ctx: TenantContext, row: SessionIndex) -> Iterator[bytes]:
    assert row.storage_key is not None
    try:
        size = ctx.container.storage.size(row.storage_key)
    except ObjectNotFoundError as exc:
        raise ApiProblem(500, "object_missing", "Internal Server Error", "a stored object is missing") from exc
    if size != row.log_bytes:
        raise ApiProblem(500, "object_corrupt", "Internal Server Error", "a stored object has the wrong size")
    return ctx.container.storage.iter_chunks(row.storage_key)


def rebuild_summary(ctx: TenantContext, row: SessionIndex) -> dict[str, Any]:
    """Recompute the plan summary from the stored file (it must equal the stored one)."""
    builder = PlanSummaryBuilder()
    digest = hashlib.sha256()
    chunks = b"".join(_hashing(open_log(ctx, row), digest))
    if digest.hexdigest() != row.log_sha256:
        raise ApiProblem(500, "object_corrupt", "Internal Server Error", "the stored log does not match its hash")
    from .chain import verify_bytes

    result = verify_bytes(chunks, on_record=builder.add)
    return builder.summary(row.session_id, result.verdict, development=row.development)


def _hashing(chunks: Iterator[bytes], digest: Any) -> Iterator[bytes]:
    for chunk in chunks:
        digest.update(chunk)
        yield chunk


def session_out(row: SessionIndex) -> SessionOut:
    return SessionOut(
        session_id=row.session_id, device_id=row.device_id, status=row.status, anchor_status=row.anchor_status,
        verdict=row.verdict, records=row.records, last_record_sha256=row.last_record_sha256,
        truncated_tail_bytes=row.truncated_tail_bytes, schema_errors=row.schema_errors, interpreted=row.interpreted,
        development=row.development, flags=list(row.flags or []), log_sha256=row.log_sha256, log_bytes=row.log_bytes,
        case_id=row.case_id, case_version=row.case_version, manifest_sha256=row.manifest_sha256,
        ticket_id=row.ticket_id, operator=row.operator, users=row.users, started_at=row.started_at,
        ended_at=row.ended_at, duration_s=row.duration_s, end_reason=row.end_reason, tools_used=row.tools_used,
        removed_tet_count=row.removed_tet_count, removed_volume_mm3=row.removed_volume_mm3,
        measurement_count=row.measurement_count, warnings=row.warnings, uploaded_at=row.uploaded_at)


def chain_out(chain: ChainResult) -> ChainVerdictOut:
    return ChainVerdictOut(**chain.as_dict())
