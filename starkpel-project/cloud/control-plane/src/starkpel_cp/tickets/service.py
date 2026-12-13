"""Rehearsal tickets (UC-08): issuance, listing and revocation.

A ticket authorises one exact case version on one device for a bounded window. It is composed as
a ``rehearsal-ticket`` document, serialised once (compact JSON, UTF-8) and signed over those exact
bytes with the tenant's ticket key through the key provider (``signed-documents.md`` section 6).
The signed envelope reaches the device in ``desired.tickets``; a revocation reaches it in
``desired.revoked_ticket_ids``.
"""

from __future__ import annotations

import hashlib
import json
import uuid
from collections.abc import Sequence
from datetime import timedelta
from typing import Any

from sqlalchemy import select

from ..cases import service as cases
from ..cases import state as sm
from ..clock import rfc3339
from ..context import TenantContext
from ..crypto import b64url_encode
from ..devices.models import Device
from ..errors import conflict, invalid_transition, not_found, unprocessable
from ..keys.provider import KeyProvider, KeyRefs
from ..security.users import known_user
from ..shadow import service as shadow
from ..tenancy.models import Tenant
from ..tenancy.repository import TenantRepository
from .models import Ticket, TicketSigningKey
from .schemas import TicketCreate, TicketOut

#: Accepted clock skew for a ``not_before`` slightly in the past (provisional design target).
PAST_TOLERANCE = timedelta(minutes=5)


def ensure_ticket_key(ctx: TenantContext, keys: KeyProvider) -> TicketSigningKey:
    row = ctx.repo.one_or_none(TicketSigningKey, TicketSigningKey.status == "active")
    if row is not None:
        return row
    ref = KeyRefs.ticket_signing(ctx.tenant_id)
    keys.ensure_key(ref, "ed25519")
    public = keys.ed25519_public_bytes(ref)
    row = ctx.repo.add(TicketSigningKey(key_id="ticket-" + hashlib.sha256(public).hexdigest()[:24], key_ref=ref,
                                        public_key_hex=public.hex(), status="active", created_at=ctx.now()))
    ctx.session.flush()
    return row


def get_ticket(repo: TenantRepository, ticket_id: str) -> Ticket:
    ticket = repo.one_or_none(Ticket, Ticket.ticket_id == ticket_id)
    if ticket is None:
        raise not_found("ticket")
    return ticket


def _check_users(ctx: TenantContext, users: list[dict[str, str]]) -> None:
    seen: set[str] = set()
    for index, user in enumerate(users):
        if user["user_id"] in seen:
            raise unprocessable("duplicate_user", f"authorized_users[{index}] repeats a user")
        seen.add(user["user_id"])
        ref = known_user(ctx.repo, user["user_id"])
        if ref is None or user["role"] not in ref.roles.split(","):
            raise unprocessable("unknown_user", f"authorized_users[{index}] is not a known user of the tenant "
                                "with that role")


def issue(ctx: TenantContext, data: TicketCreate) -> Ticket:
    from ..devices.service import require_keys

    keys = require_keys(ctx.container)
    device = ctx.repo.one_or_none(Device, Device.device_id == data.device_id)
    if device is None:
        raise not_found("device")
    if device.status != "active":
        raise conflict("device_not_active", "tickets are issued only for enrolled, active devices")
    case = cases.get_case(ctx.repo, data.case_id)
    if case.state != sm.PUBLISHED:
        raise invalid_transition("issue_ticket", case.state)
    assignment = shadow.active_assignment(ctx.repo, device.device_id, case.case_id)
    approval = cases.current_approval(ctx.repo, case)
    if assignment is None or assignment.manifest_sha256 != case.current_manifest_sha256:
        raise conflict("case_not_assigned", "the current version of the case is not assigned to this device")
    if approval is None:
        raise conflict("approval_missing", "the current bundle has no clinical approval")
    users = [{"user_id": u.user_id, "role": u.role} for u in data.authorized_users]
    _check_users(ctx, users)
    tenant = ctx.session.scalars(select(Tenant).where(Tenant.tenant_id == ctx.tenant_id)).one()
    validity = data.validity_s if data.validity_s is not None else tenant.ticket_validity_default_s
    if validity > tenant.ticket_validity_max_s:
        raise unprocessable("validity_too_long", f"the validity exceeds the tenant maximum of "
                            f"{tenant.ticket_validity_max_s} s")
    now = ctx.now()
    not_before = data.not_before or now
    if not_before < now - PAST_TOLERANCE or not_before > now + timedelta(seconds=tenant.ticket_validity_max_s):
        raise unprocessable("invalid_window", "not_before must be close to now or later, within the maximum validity")
    not_after = not_before + timedelta(seconds=validity)
    key = ensure_ticket_key(ctx, keys)
    ticket_id = str(uuid.uuid4())
    document: dict[str, Any] = {
        "ticket_format": 1, "ticket_id": ticket_id, "tenant_id": ctx.tenant_id, "device_id": device.device_id,
        "case_id": case.case_id, "case_version": assignment.case_version, "manifest_sha256": assignment.manifest_sha256,
        "authorized_users": users, "scope_note": approval.scope_note or "",
        "not_before": rfc3339(not_before), "not_after": rfc3339(not_after), "issued_at": rfc3339(now),
    }
    if ctx.container.schemas.first_issue("rehearsal-ticket", document) is not None:
        raise unprocessable("ticket_invalid", "the ticket does not validate against rehearsal-ticket")
    payload = json.dumps(document, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    envelope = {"payload": b64url_encode(payload), "sig": b64url_encode(keys.sign(key.key_ref, payload)),
                "key_id": key.key_id}
    ticket = ctx.repo.add(Ticket(
        ticket_id=ticket_id, device_id=device.device_id, case_id=case.case_id, case_version=assignment.case_version,
        manifest_sha256=assignment.manifest_sha256, authorized_users=users, key_id=key.key_id,
        envelope=json.dumps(envelope, separators=(",", ":")), not_before=not_before, not_after=not_after,
        issued_at=now, issued_by=ctx.principal.subject))
    ctx.session.flush()
    ctx.audit("ticket.issue", "ticket", ticket_id)
    shadow.publish_desired(ctx, device.device_id)
    return ticket


def revoke(ctx: TenantContext, ticket: Ticket, reason: str) -> Ticket:
    if ticket.revoked_at is not None:
        raise conflict("ticket_revoked", "the ticket is already revoked")
    shadow.revoke_ticket_rows(ctx, [ticket], reason)
    ctx.session.flush()
    shadow.publish_desired(ctx, ticket.device_id)
    return ticket


def page(repo: TenantRepository, device_id: str | None, case_id: str | None, after: int | None,
         limit: int) -> tuple[Sequence[Ticket], int | None]:
    criteria = []
    if device_id is not None:
        criteria.append(Ticket.device_id == device_id)
    if case_id is not None:
        criteria.append(Ticket.case_id == case_id)
    return repo.page(Ticket, *criteria, after=after, limit=limit, id_column=Ticket.id)


def ticket_out(ticket: Ticket, ctx: TenantContext) -> TicketOut:
    now = ctx.now()
    status = "revoked" if ticket.revoked_at is not None else (
        "expired" if ticket.not_after <= now else ("pending" if ticket.not_before > now else "valid"))
    return TicketOut(
        ticket_id=ticket.ticket_id, device_id=ticket.device_id, case_id=ticket.case_id,
        case_version=ticket.case_version, manifest_sha256=ticket.manifest_sha256,
        authorized_users=ticket.authorized_users, not_before=ticket.not_before, not_after=ticket.not_after,
        issued_at=ticket.issued_at, issued_by=ticket.issued_by, status=status,  # type: ignore[arg-type]
        revoked_at=ticket.revoked_at, revoke_reason=ticket.revoke_reason, key_id=ticket.key_id,
        envelope=json.loads(ticket.envelope), row_version=ticket.row_version)
