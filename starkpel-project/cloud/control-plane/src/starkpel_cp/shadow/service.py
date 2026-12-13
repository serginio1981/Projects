"""Device shadow, case publication to devices, and the hooks that keep ``desired`` consistent with
the case lifecycle (``docs/09-nube.md`` section 4.2; ``contracts/specs/mqtt-topics.md`` section 6).

Every change that alters what a device must have runs in **one transaction**: domain change,
recomputation of ``desired`` (version + 1 only when the content changed), outbox row, audit.
"""

from __future__ import annotations

import json
from datetime import datetime
from typing import Any

from sqlalchemy import exists, select

from ..bundles.models import Bundle
from ..cases import service as cases
from ..cases import state as sm
from ..cases.models import Case
from ..clock import rfc3339
from ..context import TenantContext
from ..devices.models import Device
from ..errors import conflict, invalid_transition, not_found, unauthorized, unprocessable
from ..outbox.service import compact_json, enqueue_desired
from ..tenancy.repository import TenantRepository
from ..tickets.models import Ticket
from .models import CaseAssignment, DeviceShadow, WithdrawnCaseVersion

#: Maximum MQTT payload (``mqtt-topics.md`` section 1, provisional) and a bound for the envelope
#: members around ``data`` (schema, ids, boot_id, seq, ts: well under 400 bytes).
MAX_PAYLOAD_BYTES = 65536
ENVELOPE_OVERHEAD_BYTES = 400


def get_shadow(repo: TenantRepository, device_id: str) -> DeviceShadow:
    shadow = repo.one_or_none(DeviceShadow, DeviceShadow.device_id == device_id)
    if shadow is None:
        raise not_found("device")
    return shadow


def create_shadow(ctx: TenantContext, device_id: str) -> DeviceShadow:
    shadow = ctx.repo.add(DeviceShadow(device_id=device_id, sim_quality="medium", telemetry_period_s=10,
                                       software_channel="stable", software_target_version=None, desired_version=0))
    ctx.session.flush()
    return shadow


# --- composition of the desired document ------------------------------------------------------


def _live_ticket_criteria(device_id: str, now: datetime) -> list[Any]:
    return [Ticket.device_id == device_id, Ticket.not_after > now]


def compose_desired(ctx: TenantContext, shadow: DeviceShadow) -> dict[str, Any]:
    """The desired state of a device without ``version``, pruned as ``mqtt-topics.md`` 6.1 asks."""
    now = ctx.now()
    repo, device_id = ctx.repo, shadow.device_id
    assignments = repo.all(CaseAssignment, CaseAssignment.device_id == device_id, CaseAssignment.active.is_(True),
                           order_by=CaseAssignment.case_id)
    live = repo.all(Ticket, *_live_ticket_criteria(device_id, now), order_by=Ticket.id)
    withdrawn = repo.all(WithdrawnCaseVersion, WithdrawnCaseVersion.device_id == device_id,
                         order_by=WithdrawnCaseVersion.id)
    live_versions = {(t.case_id, t.case_version) for t in live}
    return {
        "sim": {"quality": shadow.sim_quality},
        "telemetry": {"period_s": shadow.telemetry_period_s},
        "cases": [{"case_id": a.case_id, "case_version": a.case_version, "manifest_sha256": a.manifest_sha256}
                  for a in assignments],
        "software": {"channel": shadow.software_channel, "target_version": shadow.software_target_version},
        "tickets": [json.loads(t.envelope) for t in live if t.revoked_at is None],
        "revoked_ticket_ids": sorted(t.ticket_id for t in live if t.revoked_at is not None),
        "withdrawn_cases": [{"case_id": w.case_id, "case_version": w.case_version,
                             "withdrawn_at": rfc3339(w.withdrawn_at)}
                            for w in withdrawn if (w.case_id, w.case_version) in live_versions],
    }


def publish_desired(ctx: TenantContext, device_id: str) -> DeviceShadow:
    """Recompute ``desired``; when it changed, bump the version and queue it for the bridge."""
    shadow = get_shadow(ctx.repo, device_id)
    body = compose_desired(ctx, shadow)
    previous = {k: v for k, v in (shadow.desired_doc or {}).items() if k != "version"}
    if shadow.desired_doc is not None and previous == body:
        return shadow
    document = {"version": shadow.desired_version + 1, **body}
    if ctx.container.schemas.first_issue("shadow-desired", document) is not None:
        raise conflict("desired_too_large", "the desired state of the device would exceed the contract limits "
                       "(at most 64 cases, 32 tickets, 1024 revocations, 256 withdrawals)")
    if len(compact_json(document).encode("utf-8")) + ENVELOPE_OVERHEAD_BYTES > MAX_PAYLOAD_BYTES:
        raise conflict("desired_too_large", "the desired state of the device would not fit in one MQTT message")
    shadow.desired_doc = document
    shadow.desired_version = document["version"]
    shadow.desired_updated_at = ctx.now()
    enqueue_desired(ctx, device_id, document)
    return shadow


# --- settings, assignment ---------------------------------------------------------------------


def update_settings(ctx: TenantContext, shadow: DeviceShadow, changes: dict[str, Any]) -> DeviceShadow:
    """Settings part of ``desired`` (``tenant_admin``): quality, telemetry period, software."""
    from ..ota.models import OtaRelease

    channel_changed = changes.get("software_channel") not in (None, shadow.software_channel)
    for field in ("sim_quality", "telemetry_period_s", "software_channel"):
        if field in changes and changes[field] is not None:
            setattr(shadow, field, changes[field])
    if "software_target_version" in changes:
        shadow.software_target_version = changes["software_target_version"]
    target = shadow.software_target_version
    if target is not None and ("software_target_version" in changes or channel_changed):
        # the pair (channel, target) is checked whenever either part changes: a channel change must
        # not leave a target version that has no release in the new channel
        release = ctx.session.scalars(select(OtaRelease).where(
            OtaRelease.channel == shadow.software_channel, OtaRelease.version == target)).first()
        if release is None:
            raise unprocessable("unknown_release", "no OTA release with this version in the device's channel; "
                                "send software_target_version with the new channel (or null)")
    ctx.audit("device.shadow_update", "device", shadow.device_id)
    return publish_desired(ctx, shadow.device_id)


def active_assignment(repo: TenantRepository, device_id: str, case_id: str) -> CaseAssignment | None:
    return repo.one_or_none(CaseAssignment, CaseAssignment.device_id == device_id,
                            CaseAssignment.case_id == case_id, CaseAssignment.active.is_(True))


def assign_case(ctx: TenantContext, device: Device, case_id: str) -> tuple[CaseAssignment, bool]:
    """Publish a case to a device (UC-07). A ``clinically_approved`` case becomes ``published``;
    only the bundle that holds the current clinical approval can be assigned."""
    if device.status == "revoked":
        raise conflict("device_revoked", "the device is revoked")
    case = cases.get_case(ctx.repo, case_id)
    if case.state == sm.CLINICALLY_APPROVED:
        cases.mark_published(ctx, case)
    elif case.state != sm.PUBLISHED:
        raise invalid_transition("assign_to_device", case.state)
    approval = cases.current_approval(ctx.repo, case)
    if approval is None or approval.manifest_sha256 != case.current_manifest_sha256:
        raise conflict("approval_missing", "the current bundle has no clinical approval")
    existing = active_assignment(ctx.repo, device.device_id, case_id)
    if existing is not None and existing.manifest_sha256 == case.current_manifest_sha256:
        return existing, False
    if existing is not None:
        _end_assignment(ctx, existing, "superseded")
    assert case.current_manifest_sha256 is not None and case.current_case_version is not None
    assignment = ctx.repo.add(CaseAssignment(
        device_id=device.device_id, case_id=case_id, case_version=case.current_case_version,
        manifest_sha256=case.current_manifest_sha256, active=True, assigned_at=ctx.now(),
        assigned_by=ctx.principal.subject))
    ctx.session.flush()
    ctx.audit("device.assign_case", "device", device.device_id)
    publish_desired(ctx, device.device_id)
    return assignment, True


def _end_assignment(ctx: TenantContext, assignment: CaseAssignment, reason: str) -> None:
    assignment.active = False
    assignment.ended_at = ctx.now()
    assignment.ended_by = ctx.principal.subject
    assignment.end_reason = reason


def revoke_ticket_rows(ctx: TenantContext, tickets: list[Ticket], reason: str) -> set[str]:
    """Mark tickets revoked (no publication); returns the affected devices."""
    devices: set[str] = set()
    for ticket in tickets:
        if ticket.revoked_at is None:
            ticket.revoked_at = ctx.now()
            ticket.revoked_by = ctx.principal.subject
            ticket.revoke_reason = reason
            ctx.audit("ticket.revoke", "ticket", ticket.ticket_id)
            devices.add(ticket.device_id)
    return devices


def unassign_case(ctx: TenantContext, device: Device, case_id: str) -> CaseAssignment:
    assignment = active_assignment(ctx.repo, device.device_id, case_id)
    if assignment is None:
        raise not_found("assignment")
    _end_assignment(ctx, assignment, "unassigned")
    live = ctx.repo.all(Ticket, Ticket.case_id == case_id, *_live_ticket_criteria(device.device_id, ctx.now()))
    revoke_ticket_rows(ctx, list(live), "case_unassigned")
    ctx.audit("device.unassign_case", "device", device.device_id)
    publish_desired(ctx, device.device_id)
    return assignment


# --- hooks on the case lifecycle and the device API --------------------------------------------


def _take_case_off_devices(ctx: TenantContext, case: Case, reason: str, record_withdrawal: bool) -> None:
    devices: set[str] = set()
    now = ctx.now()
    for assignment in ctx.repo.all(CaseAssignment, CaseAssignment.case_id == case.case_id,
                                   CaseAssignment.active.is_(True), order_by=CaseAssignment.id):
        _end_assignment(ctx, assignment, reason)
        devices.add(assignment.device_id)
        if record_withdrawal and ctx.repo.one_or_none(
                WithdrawnCaseVersion, WithdrawnCaseVersion.device_id == assignment.device_id,
                WithdrawnCaseVersion.case_id == case.case_id,
                WithdrawnCaseVersion.case_version == assignment.case_version) is None:
            ctx.repo.add(WithdrawnCaseVersion(device_id=assignment.device_id, case_id=case.case_id,
                                              case_version=assignment.case_version, withdrawn_at=now))
    live = ctx.repo.all(Ticket, Ticket.case_id == case.case_id, Ticket.not_after > now, order_by=Ticket.id)
    devices |= revoke_ticket_rows(ctx, list(live), "case_" + reason)
    devices |= {t.device_id for t in live}
    ctx.session.flush()
    for device_id in sorted(devices):
        publish_desired(ctx, device_id)


def on_case_withdrawn(ctx: TenantContext, case: Case) -> None:
    """Withdrawal (brief, section 9.2): off ``desired.cases``, listed in ``withdrawn_cases``,
    tickets revoked; the device then refuses new sessions on it."""
    _take_case_off_devices(ctx, case, "withdrawn", record_withdrawal=True)


def on_case_archived(ctx: TenantContext, case: Case) -> None:
    """Archiving a published case takes it off the devices and revokes its tickets."""
    _take_case_off_devices(ctx, case, "archived", record_withdrawal=False)


def before_case_deleted(ctx: TenantContext, case: Case) -> None:
    now = ctx.now()
    assigned = ctx.session.scalar(select(exists().where(
        CaseAssignment.tenant_id == ctx.tenant_id, CaseAssignment.case_id == case.case_id,
        CaseAssignment.active.is_(True))))
    live = ctx.repo.all(Ticket, Ticket.case_id == case.case_id, Ticket.not_after > now, Ticket.revoked_at.is_(None))
    if assigned or live:
        raise conflict("case_in_use", "the case is assigned to devices or has valid tickets; withdraw it first")


def device_bundle_access(ctx: TenantContext, case: Case, bundle: Bundle) -> bool:
    """A device may download only a bundle assigned to it, of a published case."""
    if case.state != sm.PUBLISHED or case.current_manifest_sha256 != bundle.manifest_sha256:
        return False
    assignment = active_assignment(ctx.repo, ctx.principal.subject, case.case_id)
    return assignment is not None and assignment.manifest_sha256 == bundle.manifest_sha256


def device_must_be_active(ctx: TenantContext) -> None:
    """Every device endpoint: the calling device exists in the token's tenant and is ``active``."""
    device = ctx.repo.one_or_none(Device, Device.device_id == ctx.principal.subject)
    if device is None or device.status != "active":
        raise unauthorized("device_inactive", "the device is not enrolled or was revoked")


# --- read model -------------------------------------------------------------------------------


def pending_differences(shadow: DeviceShadow) -> list[dict[str, Any]]:
    """What ``reported`` does not yet reflect of ``desired`` (no delta topic: the cloud compares)."""
    desired = shadow.desired_doc or {}
    reported = shadow.reported_doc
    if reported is None:
        return [{"field": "reported", "desired": desired.get("version"), "reported": None}]
    out: list[dict[str, Any]] = []

    def differ(field: str, want: Any, have: Any) -> None:
        if want != have:
            out.append({"field": field, "desired": want, "reported": have})

    differ("desired_version_applied", desired.get("version"), reported.get("desired_version_applied"))
    differ("sim.quality", desired.get("sim", {}).get("quality"), reported.get("sim", {}).get("quality"))
    differ("telemetry.period_s", desired.get("telemetry", {}).get("period_s"),
           reported.get("telemetry", {}).get("period_s"))
    software = desired.get("software", {})
    differ("software.channel", software.get("channel"), reported.get("software", {}).get("channel"))
    if software.get("target_version") is not None:
        differ("software.version", software.get("target_version"), reported.get("software", {}).get("version"))
    on_device = {(c.get("case_id"), c.get("case_version"), c.get("manifest_sha256")): c.get("sync_state")
                 for c in reported.get("cases", [])}
    wanted = set()
    for case in desired.get("cases", []):
        key = (case["case_id"], case["case_version"], case["manifest_sha256"])
        wanted.add(key)
        differ(f"cases[{case['case_id']}]", "synced", on_device.get(key))
    for key, state in sorted(on_device.items(), key=str):
        if key not in wanted:
            differ(f"cases[{key[0]}]", "absent", state)
    for ticket in reported.get("tickets", []):
        if ticket.get("status") == "rejected":
            differ(f"tickets[{ticket.get('ticket_id')}]", "accepted", ticket.get("error"))
    if reported.get("desired_error") is not None:
        differ("desired_error", None, reported["desired_error"])
    return out


def refuse_unknown_device(repo: TenantRepository, device_id: str) -> Device:
    device = repo.one_or_none(Device, Device.device_id == device_id)
    if device is None:
        raise not_found("device")
    return device



def refresh_all(ctx: TenantContext) -> int:
    """Recompute ``desired`` of every device of the tenant (periodic pruning of expired tickets and
    withdrawals, ``mqtt-topics.md`` 6.1). Returns how many changed."""
    changed = 0
    for row in ctx.repo.all(DeviceShadow, order_by=DeviceShadow.id):
        device = ctx.repo.one_or_none(Device, Device.device_id == row.device_id)
        if device is None or device.status == "revoked":
            continue
        before = row.desired_version
        publish_desired(ctx, row.device_id)
        changed += row.desired_version != before
    return changed
