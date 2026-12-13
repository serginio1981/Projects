"""Append-only audit log with one SHA-256 hash chain per tenant.

Each event stores the exact bytes of its canonical content (sorted keys, no spaces, ASCII), which
include the hash of the previous event. ``record_hash`` = SHA-256 of those bytes. The first event
of a tenant links to 64 zeros. Verification walks the chain in ``seq`` order and reports the first
event that does not fit: a gap in the numbering, a broken link, content that does not hash to
``record_hash``, indexed columns that differ from the content, or a chain head that does not
match the last event (detects removal of the newest rows).

Events never contain case content: only identifiers, the action, the outcome and a stable code.
Limit: whoever can rewrite the whole table and the head can rebuild a consistent chain; there is
no external anchoring in v0.1 (``docs/10-seguridad-y-privacidad.md``, section 6).
"""

from __future__ import annotations

import hashlib
import json
import re
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import datetime

from sqlalchemy import select
from sqlalchemy.orm import Session

from ..clock import rfc3339
from ..tenancy.scope import TenantScopeError, current_tenant
from .models import AuditChainHead, AuditEvent

GENESIS_HASH = "0" * 64
CONTENT_VERSION = 1
_SAFE_ID = re.compile(r"^[A-Za-z0-9._:|-]{1,128}\Z")
_SAFE_CODE = re.compile(r"^[a-z0-9_.]{1,64}\Z")


@dataclass(frozen=True)
class Actor:
    """Who acted: an opaque user id, a device id, or the system itself."""

    type: str  # "user" | "device" | "system"
    id: str
    roles: tuple[str, ...] = ()


def safe_identifier(value: str | None) -> str | None:
    """Identifiers taken from requests are stored only if they look like identifiers (no free text)."""
    if value is None:
        return None
    return value if _SAFE_ID.match(value) else "<invalid>"


def canonical_content(fields: dict[str, object]) -> str:
    return json.dumps(fields, sort_keys=True, separators=(",", ":"), ensure_ascii=True)


def _content_fields(event: AuditEvent) -> dict[str, object]:
    return {
        "v": CONTENT_VERSION,
        "seq": event.seq,
        "tenant_id": event.tenant_id,
        "at": rfc3339(event.at),
        "actor": {"type": event.actor_type, "id": event.actor_id, "roles": event.actor_roles},
        "action": event.action,
        "resource": {"type": event.resource_type, "id": event.resource_id},
        "outcome": event.outcome,
        "code": event.code,
        "request_id": event.request_id,
        "prev": event.prev_hash,
    }


def append(
    session: Session,
    tenant_id: str,
    *,
    actor: Actor,
    action: str,
    resource_type: str | None,
    resource_id: str | None,
    outcome: str,
    at: datetime,
    code: str | None = None,
    request_id: str | None = None,
) -> AuditEvent:
    """Append one event to the tenant's chain, inside the caller's transaction."""
    if current_tenant(session) != tenant_id:
        raise TenantScopeError("audit events are appended only within the tenant's own scope")
    if outcome not in {"success", "denied", "rejected", "error"}:
        raise ValueError(f"unknown audit outcome {outcome!r}")
    if code is not None and not _SAFE_CODE.match(code):
        code = "unspecified"
    head = session.scalars(
        select(AuditChainHead).where(AuditChainHead.tenant_id == tenant_id).with_for_update()
    ).one_or_none()
    if head is None:
        head = AuditChainHead(tenant_id=tenant_id, last_seq=0, last_hash=GENESIS_HASH)
        session.add(head)
    event = AuditEvent(
        tenant_id=tenant_id,
        seq=head.last_seq + 1,
        at=at,
        actor_type=actor.type,
        actor_id=safe_identifier(actor.id) or "<none>",
        actor_roles=",".join(sorted(actor.roles)),
        action=action,
        resource_type=resource_type,
        resource_id=safe_identifier(resource_id),
        outcome=outcome,
        code=code,
        request_id=safe_identifier(request_id),
        prev_hash=head.last_hash,
    )
    event.content = canonical_content(_content_fields(event))
    event.record_hash = hashlib.sha256(event.content.encode("ascii")).hexdigest()
    head.last_seq = event.seq
    head.last_hash = event.record_hash
    session.add(event)
    session.flush()
    return event


@dataclass(frozen=True)
class ChainVerdict:
    intact: bool
    events_checked: int
    first_bad_seq: int | None = None
    reason: str | None = None


def verify_chain(session: Session, tenant_id: str, batch_size: int = 1000) -> ChainVerdict:
    """Recompute the chain of ``tenant_id`` and report the first event that does not fit."""
    if current_tenant(session) != tenant_id:
        raise TenantScopeError("the chain is verified only within the tenant's own scope")
    expected_seq, prev_hash, checked = 1, GENESIS_HASH, 0
    last_seen = 0
    while True:
        rows: Sequence[AuditEvent] = session.scalars(
            select(AuditEvent)
            .where(AuditEvent.tenant_id == tenant_id, AuditEvent.seq > last_seen)
            .order_by(AuditEvent.seq)
            .limit(batch_size)
        ).all()
        if not rows:
            break
        for event in rows:
            if event.seq != expected_seq:
                return ChainVerdict(False, checked, expected_seq, "missing_event")
            if event.prev_hash != prev_hash:
                return ChainVerdict(False, checked, event.seq, "prev_hash_mismatch")
            if hashlib.sha256(event.content.encode("utf-8")).hexdigest() != event.record_hash:
                return ChainVerdict(False, checked, event.seq, "record_hash_mismatch")
            if event.content != canonical_content(_content_fields(event)):
                return ChainVerdict(False, checked, event.seq, "content_mismatch")
            prev_hash = event.record_hash
            expected_seq += 1
            checked += 1
            last_seen = event.seq
    head = session.scalars(select(AuditChainHead).where(AuditChainHead.tenant_id == tenant_id)).one_or_none()
    head_seq = head.last_seq if head else 0
    head_hash = head.last_hash if head else GENESIS_HASH
    if head_seq != checked or head_hash != prev_hash:
        return ChainVerdict(False, checked, checked + 1 if head_seq > checked else head_seq, "head_mismatch")
    return ChainVerdict(True, checked)


def list_events(
    session: Session,
    tenant_id: str,
    *,
    after_seq: int | None,
    limit: int,
    action: str | None = None,
    resource_type: str | None = None,
    resource_id: str | None = None,
    actor_id: str | None = None,
) -> tuple[Sequence[AuditEvent], int | None]:
    """Events in ``seq`` order with optional filters; returns the page and the next ``after_seq``."""
    stmt = select(AuditEvent).where(AuditEvent.tenant_id == tenant_id)
    if after_seq is not None:
        stmt = stmt.where(AuditEvent.seq > after_seq)
    if action:
        stmt = stmt.where(AuditEvent.action == action)
    if resource_type:
        stmt = stmt.where(AuditEvent.resource_type == resource_type)
    if resource_id:
        stmt = stmt.where(AuditEvent.resource_id == resource_id)
    if actor_id:
        stmt = stmt.where(AuditEvent.actor_id == actor_id)
    rows = session.scalars(stmt.order_by(AuditEvent.seq).limit(limit + 1)).all()
    if len(rows) > limit:
        rows = rows[:limit]
        return rows, rows[-1].seq
    return rows, None
