"""Response models of the audit module."""

from __future__ import annotations

from datetime import datetime

from pydantic import BaseModel

from .models import AuditEvent


class AuditEventOut(BaseModel):
    seq: int
    at: datetime
    actor_type: str
    actor_id: str
    actor_roles: list[str]
    action: str
    resource_type: str | None
    resource_id: str | None
    outcome: str
    code: str | None
    request_id: str | None
    prev_hash: str
    record_hash: str

    @classmethod
    def of(cls, event: AuditEvent) -> AuditEventOut:
        return cls(seq=event.seq, at=event.at, actor_type=event.actor_type, actor_id=event.actor_id,
                   actor_roles=[r for r in event.actor_roles.split(",") if r], action=event.action,
                   resource_type=event.resource_type, resource_id=event.resource_id, outcome=event.outcome,
                   code=event.code, request_id=event.request_id, prev_hash=event.prev_hash,
                   record_hash=event.record_hash)


class AuditPage(BaseModel):
    items: list[AuditEventOut]
    next_cursor: str | None


class ChainVerdictOut(BaseModel):
    intact: bool
    events_checked: int
    first_bad_seq: int | None
    reason: str | None
