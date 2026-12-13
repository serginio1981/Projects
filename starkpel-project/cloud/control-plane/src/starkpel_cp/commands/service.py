"""Device commands (``contracts/specs/mqtt-topics.md`` section 9; UC-27, UC-28).

A command is stored and queued in the outbox in the same transaction; the bridge publishes it on
``cmd/req/{cmd_id}`` (never retained) unless it expired first. The device answers on
``cmd/res/{cmd_id}``: at most one ``accepted`` and exactly one terminal answer. A command without a
terminal answer by ``expires_at`` plus a grace period becomes ``no_response`` (a cloud status).
"""

from __future__ import annotations

import json
import re
import uuid
from collections.abc import Sequence
from datetime import datetime, timedelta
from typing import Any

from sqlalchemy import select

from ..clock import parse_rfc3339_utc, rfc3339
from ..context import TenantContext
from ..devices.models import Device
from ..errors import conflict, not_found, unprocessable
from ..ota.models import OtaRelease
from ..outbox.service import enqueue_command
from ..shadow.service import get_shadow
from ..tenancy.repository import TenantRepository
from .models import Command
from .schemas import CommandCreate, CommandOut

OPEN_STATUSES = ("pending", "accepted")
TERMINAL_DEVICE_STATUSES = ("rejected", "succeeded", "failed", "expired")
_UUID = re.compile(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\Z")


def get_command(repo: TenantRepository, device_id: str, cmd_id: str) -> Command:
    command = repo.one_or_none(Command, Command.device_id == device_id, Command.cmd_id == cmd_id)
    if command is None:
        raise not_found("command")
    return command


def _start_ota_params(ctx: TenantContext, device: Device, params: dict[str, Any]) -> dict[str, Any]:
    release_id = params.get("release_id")
    if set(params) != {"release_id"} or not isinstance(release_id, str) or not _UUID.match(release_id):
        raise unprocessable("invalid_params", "start_ota takes exactly {\"release_id\": <uuid>}")
    release = ctx.session.scalars(select(OtaRelease).where(OtaRelease.release_id == release_id)).first()
    if release is None:
        raise unprocessable("unknown_release", "no OTA release with this id")
    if release.channel != get_shadow(ctx.repo, device.device_id).software_channel:
        raise unprocessable("wrong_channel", "the release is not in the device's software channel")
    if release.not_after <= ctx.now():
        raise unprocessable("manifest_expired", "the release manifest has expired")
    return {"manifest": json.loads(release.envelope)}


def create(ctx: TenantContext, device: Device, data: CommandCreate) -> Command:
    if device.status != "active":
        raise conflict("device_not_active", "commands are sent only to enrolled, active devices")
    settings = ctx.container.settings
    ttl = data.ttl_s if data.ttl_s is not None else settings.command_default_ttl_s
    if ttl > settings.command_max_ttl_s:
        raise unprocessable("ttl_too_long", f"ttl_s exceeds the maximum of {settings.command_max_ttl_s} s")
    params = _start_ota_params(ctx, device, data.params) if data.name == "start_ota" else data.params
    now = ctx.now()
    expires_at = now + timedelta(seconds=ttl)
    document = {"cmd_id": str(uuid.uuid4()), "name": data.name, "params": params, "issued_at": rfc3339(now),
                "expires_at": rfc3339(expires_at)}
    if ctx.container.schemas.first_issue("command-request", document) is not None:
        raise unprocessable("invalid_params", f"the parameters do not validate for {data.name}")
    command = ctx.repo.add(Command(cmd_id=document["cmd_id"], device_id=device.device_id, name=data.name,
                                   params=params, issued_at=now, expires_at=expires_at,
                                   issued_by=ctx.principal.subject, status="pending", updated_at=now))
    enqueue_command(ctx, device.device_id, document, expires_at)
    ctx.session.flush()
    ctx.audit("device.command", "command", command.cmd_id)
    return command


def apply_response(ctx: TenantContext, device_id: str, response: dict[str, Any]) -> str:
    """Apply a validated ``command-response`` of ``device_id``. Returns ``applied``, ``duplicate``,
    ``unknown`` (no such command for this device) or ``out_of_order`` (a transition the contract
    does not allow, kept out of the record)."""
    command = ctx.repo.one_or_none(Command, Command.device_id == device_id, Command.cmd_id == response["cmd_id"])
    if command is None:
        return "unknown"
    status = response["status"]
    if command.status == status:
        return "duplicate"
    allowed = {
        "pending": {"accepted", *TERMINAL_DEVICE_STATUSES},
        "accepted": {"succeeded", "failed"},
        "no_response": {"accepted", *TERMINAL_DEVICE_STATUSES},
    }.get(command.status, set())
    if status not in allowed:
        return "out_of_order"
    now = ctx.now()
    command.status = status
    command.detail = response["detail"]
    command.updated_at = now
    if status == "accepted":
        command.accepted_at = now
    else:
        finished = response.get("finished_at")
        command.finished_at = parse_rfc3339_utc(finished) if isinstance(finished, str) else now
    ctx.audit("device.command_response", "command", command.cmd_id, outcome="success",
              code=status)
    return "applied"


def sweep(ctx: TenantContext, now: datetime) -> int:
    """Mark open commands without a terminal answer past ``expires_at`` + grace as ``no_response``."""
    grace = timedelta(seconds=ctx.container.settings.command_no_response_grace_s)
    stale = ctx.repo.all(Command, Command.status.in_(OPEN_STATUSES), Command.expires_at <= now - grace,
                         order_by=Command.id)
    for command in stale:
        command.status = "no_response"
        command.updated_at = now
    return len(stale)


def cancel_for_device(ctx: TenantContext, device_id: str) -> None:
    """A revoked device never answers: its open commands end as ``cancelled``."""
    now = ctx.now()
    for command in ctx.repo.all(Command, Command.device_id == device_id, Command.status.in_(OPEN_STATUSES),
                                order_by=Command.id):
        command.status = "cancelled"
        command.updated_at = now


def page(repo: TenantRepository, device_id: str, after: int | None, limit: int) -> tuple[Sequence[Command], int | None]:
    return repo.page(Command, Command.device_id == device_id, after=after, limit=limit, id_column=Command.id)


def command_out(command: Command) -> CommandOut:
    return CommandOut(cmd_id=command.cmd_id, device_id=command.device_id, name=command.name,  # type: ignore[arg-type]
                      params=command.params, issued_at=command.issued_at, expires_at=command.expires_at,
                      issued_by=command.issued_by, status=command.status,  # type: ignore[arg-type]
                      detail=command.detail, accepted_at=command.accepted_at, finished_at=command.finished_at)
