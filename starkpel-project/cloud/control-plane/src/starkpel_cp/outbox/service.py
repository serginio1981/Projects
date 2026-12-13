"""Writing to and draining the outbox (``docs/09-nube.md`` sections 4.2 and 5.2)."""

from __future__ import annotations

import json
from collections.abc import Sequence
from datetime import datetime
from typing import Any

from sqlalchemy import select, update
from sqlalchemy.orm import Session

from ..context import TenantContext
from .models import OutboxMessage

DESIRED_SCHEMA = "shadow-desired/1"
COMMAND_SCHEMA = "command-request/1"


def topic_prefix(tenant_id: str, device_id: str) -> str:
    return f"starkpel/v1/{tenant_id}/devices/{device_id}"


def compact_json(value: Any) -> str:
    return json.dumps(value, separators=(",", ":"), ensure_ascii=False)


def enqueue_desired(ctx: TenantContext, device_id: str, document: dict[str, Any]) -> OutboxMessage:
    """Queue the complete desired state of a device (retained). Older pending versions stay in the
    table but the bridge only publishes the newest one."""
    row = OutboxMessage(tenant_id=ctx.tenant_id, device_id=device_id, kind="desired",
                        topic=topic_prefix(ctx.tenant_id, device_id) + "/state/desired", schema=DESIRED_SCHEMA,
                        data=compact_json(document), retain=True, desired_version=document["version"],
                        created_at=ctx.now(), status="pending")
    ctx.session.add(row)
    return row


def enqueue_command(ctx: TenantContext, device_id: str, document: dict[str, Any],
                    expires_at: datetime) -> OutboxMessage:
    """Queue a command request (never retained)."""
    row = OutboxMessage(tenant_id=ctx.tenant_id, device_id=device_id, kind="command",
                        topic=topic_prefix(ctx.tenant_id, device_id) + f"/cmd/req/{document['cmd_id']}",
                        schema=COMMAND_SCHEMA, data=compact_json(document), retain=False,
                        cmd_id=document["cmd_id"], expires_at=expires_at, created_at=ctx.now(), status="pending")
    ctx.session.add(row)
    return row


def pending(session: Session, limit: int) -> Sequence[OutboxMessage]:
    """Pending rows in creation order."""
    return session.scalars(select(OutboxMessage).where(OutboxMessage.status == "pending")
                           .order_by(OutboxMessage.id).limit(limit)).all()


def newer_desired_exists(session: Session, row: OutboxMessage) -> bool:
    found = session.scalars(select(OutboxMessage.id).where(
        OutboxMessage.tenant_id == row.tenant_id, OutboxMessage.device_id == row.device_id,
        OutboxMessage.kind == "desired", OutboxMessage.id > row.id)).first()
    return found is not None


def supersede_device(session: Session, tenant_id: str, device_id: str) -> None:
    """Drop the pending messages of a device (used when it is revoked)."""
    session.execute(update(OutboxMessage).where(
        OutboxMessage.tenant_id == tenant_id, OutboxMessage.device_id == device_id,
        OutboxMessage.status == "pending", OutboxMessage.kind == "command").values(status="superseded"))


def count_pending(session: Session) -> int:
    return len(session.scalars(select(OutboxMessage.id).where(OutboxMessage.status == "pending")).all())
