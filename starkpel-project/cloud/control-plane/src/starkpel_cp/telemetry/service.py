"""Ingestion of what devices publish (called by the bridge) and the cloud alerts
(``docs/09-nube.md`` section 6; ``contracts/specs/mqtt-topics.md`` sections 5 to 8).

Every function takes already validated data: the bridge has checked the envelope, the topic
identity, the device status and the ``(boot_id, seq)`` duplicate before calling here. The
per-type keys (``event_id``, ``reported.version``, ``(boot_id, seq)`` of a series sample) are
checked here too, against the database, so a redelivery after a bridge restart is still ignored.

Alert rules (thresholds in the configuration, provisional design targets):

- ``latency``: the p95 of ``ingress_to_frame_emit`` exceeds ``latency_target_p95_us`` in
  ``latency_alert_windows`` consecutive windows with an active session. Closes after the same
  number of consecutive windows within the threshold; a window without an active session counts
  as within it (no rehearsal is affected). A window without that stage changes nothing.
- ``presence``: ``offline`` with reason ``connection_lost`` for longer than
  ``presence_alert_after_s`` (graceful shutdown opens nothing). Closes when ``online`` again.
- ``peripheral``: ``reported.peripheral.connected`` false, or a ``peripheral_lost`` alarm not
  cleared, for longer than ``peripheral_alert_after_s``. Closes when connected and cleared.

Times: the alerts use the cloud's (injected) clock and receive times, never the device clock.
"""

from __future__ import annotations

import uuid
from collections.abc import Sequence
from datetime import datetime, timedelta
from typing import Any

from sqlalchemy.exc import IntegrityError

from ..clock import parse_rfc3339_utc
from ..context import TenantContext
from ..devices.models import Device
from ..tenancy.repository import TenantRepository
from .models import Alert, DeviceEvent, DeviceHealth, LatencyWindow, MetricsSample

RUNTIME_STAGE = "ingress_to_frame_emit"
ALERT_KINDS = ("latency", "presence", "peripheral")


def health_of(ctx: TenantContext, device_id: str) -> DeviceHealth:
    health = ctx.repo.one_or_none(DeviceHealth, DeviceHealth.device_id == device_id)
    if health is None:
        health = ctx.repo.add(DeviceHealth(device_id=device_id, peripheral_alarm_raised=False,
                                           latency_exceed_streak=0, latency_ok_streak=0))
        ctx.session.flush()
    return health


# --- presence ---------------------------------------------------------------------------------


def ingest_presence(ctx: TenantContext, device_id: str, boot_id: str, data: dict[str, Any]) -> str:
    """Returns ``applied`` or ``stale`` (an ``offline`` of an earlier connection)."""
    health = health_of(ctx, device_id)
    connected_at = parse_rfc3339_utc(data["connected_at"])
    if health.presence_connected_at is not None and connected_at < health.presence_connected_at:
        return "stale"
    if (data["status"] == health.presence_status and data["reason"] == health.presence_reason
            and connected_at == health.presence_connected_at):
        return "stale"  # a retained copy of what we already have
    now = ctx.now()
    health.presence_status = data["status"]
    health.presence_reason = data["reason"]
    health.presence_connected_at = connected_at
    health.presence_boot_id = boot_id
    health.presence_since = now  # the cloud dates a disconnection with its own receive time
    health.agent_version = data["agent_version"]
    evaluate_device(ctx, health, now)
    return "applied"


# --- reported ---------------------------------------------------------------------------------


def ingest_reported(ctx: TenantContext, device_id: str, data: dict[str, Any]) -> str:
    from ..shadow.service import get_shadow

    shadow = get_shadow(ctx.repo, device_id)
    if shadow.reported_version is not None and data["version"] <= shadow.reported_version:
        return "duplicate"
    now = ctx.now()
    shadow.reported_doc = data
    shadow.reported_version = data["version"]
    shadow.reported_at = now
    health = health_of(ctx, device_id)
    connected = data["peripheral"]["connected"]
    health.peripheral_connected = connected
    _update_peripheral_down(health, now)
    evaluate_device(ctx, health, now)
    return "applied"


def _update_peripheral_down(health: DeviceHealth, now: datetime) -> None:
    down = health.peripheral_connected is False or health.peripheral_alarm_raised
    if down and health.peripheral_down_since is None:
        health.peripheral_down_since = now
    elif not down:
        health.peripheral_down_since = None


# --- series -----------------------------------------------------------------------------------


def _insert_unique(ctx: TenantContext, row: Any) -> bool:
    """Insert a series row; False when its unique key already exists (redelivery)."""
    try:
        with ctx.session.begin_nested():
            ctx.repo.add(row)
            ctx.session.flush()
    except IntegrityError:
        return False
    return True


def ingest_metrics(ctx: TenantContext, device_id: str, boot_id: str, seq: int, ts: str,
                   data: dict[str, Any]) -> str:
    row = MetricsSample(device_id=device_id, boot_id=boot_id, seq=seq, ts=parse_rfc3339_utc(ts),
                        received_at=ctx.now(), data=data)
    return "applied" if _insert_unique(ctx, row) else "duplicate"


def _runtime_p95(data: dict[str, Any]) -> int | None:
    for stage in data["stages"]:
        if stage["stage"] == RUNTIME_STAGE:
            return int(stage["p95_us"])
    return None


def ingest_latency(ctx: TenantContext, device_id: str, boot_id: str, seq: int, data: dict[str, Any]) -> str:
    threshold = ctx.container.settings.latency_target_p95_us
    p95 = _runtime_p95(data)
    exceeds = None if p95 is None else p95 > threshold
    row = LatencyWindow(device_id=device_id, boot_id=boot_id, seq=seq,
                        window_start=parse_rfc3339_utc(data["window_start"]), window_s=data["window_s"],
                        session_id=data["session_id"], runtime_p95_us=p95,
                        device_target_met=data["runtime_target_met"], exceeds_target=exceeds,
                        received_at=ctx.now(), data=data)
    if not _insert_unique(ctx, row):
        return "duplicate"
    if exceeds is not None:
        health = health_of(ctx, device_id)
        if exceeds and data["session_id"] is not None:
            health.latency_exceed_streak += 1
            health.latency_ok_streak = 0
        else:
            health.latency_ok_streak += 1
            health.latency_exceed_streak = 0
        evaluate_device(ctx, health, ctx.now(), latency_p95=p95)
    return "applied"


# --- events -----------------------------------------------------------------------------------


def ingest_event(ctx: TenantContext, device_id: str, data: dict[str, Any]) -> str:
    row = DeviceEvent(device_id=device_id, event_id=data["event_id"], event=data["event"],
                      occurred_at=parse_rfc3339_utc(data["occurred_at"]), received_at=ctx.now(),
                      session_id=data.get("session_id"), data=data)
    if not _insert_unique(ctx, row):
        return "duplicate"
    if data["event"] == "alarm" and data["code"] == "peripheral_lost":
        health = health_of(ctx, device_id)
        health.peripheral_alarm_raised = data["state"] == "raised"
        _update_peripheral_down(health, ctx.now())
        evaluate_device(ctx, health, ctx.now())
    elif data["event"] == "session_ended":
        from ..sessions.service import record_anchor

        record_anchor(ctx, device_id, data)
    return "applied"


# --- alerts -----------------------------------------------------------------------------------


def _open_alert(ctx: TenantContext, device_id: str, kind: str) -> Alert | None:
    return ctx.repo.one_or_none(Alert, Alert.device_id == device_id, Alert.kind == kind, Alert.state == "open")


def _set_alert(ctx: TenantContext, device_id: str, kind: str, should_be_open: bool, now: datetime,
               detail: dict[str, Any]) -> None:
    current = _open_alert(ctx, device_id, kind)
    if should_be_open and current is None:
        ctx.repo.add(Alert(alert_id=str(uuid.uuid4()), device_id=device_id, kind=kind, state="open", opened_at=now,
                           closed_at=None, detail=detail))
        ctx.session.flush()
        ctx.audit("alert.open", "device", device_id, code=kind)
    elif not should_be_open and current is not None:
        current.state = "closed"
        current.closed_at = now
        ctx.audit("alert.close", "device", device_id, code=kind)


def evaluate_device(ctx: TenantContext, health: DeviceHealth, now: datetime, *, latency_p95: int | None = None) -> None:
    settings = ctx.container.settings
    # presence
    lost = health.presence_status == "offline" and health.presence_reason == "connection_lost"
    if lost and health.presence_since is not None:
        overdue = now - health.presence_since > timedelta(seconds=settings.presence_alert_after_s)
        if overdue:
            _set_alert(ctx, health.device_id, "presence", True, now,
                       {"offline_since": health.presence_since.isoformat(), "after_s": settings.presence_alert_after_s})
    elif health.presence_status == "online" or health.presence_reason == "graceful_shutdown":
        _set_alert(ctx, health.device_id, "presence", False, now, {})
    # peripheral
    if health.peripheral_down_since is not None:
        if now - health.peripheral_down_since > timedelta(seconds=settings.peripheral_alert_after_s):
            _set_alert(ctx, health.device_id, "peripheral", True, now,
                       {"down_since": health.peripheral_down_since.isoformat(),
                        "after_s": settings.peripheral_alert_after_s})
    else:
        _set_alert(ctx, health.device_id, "peripheral", False, now, {})
    # latency
    windows = settings.latency_alert_windows
    if health.latency_exceed_streak >= windows:
        _set_alert(ctx, health.device_id, "latency", True, now,
                   {"stage": RUNTIME_STAGE, "threshold_p95_us": settings.latency_target_p95_us,
                    "windows": windows, "last_p95_us": latency_p95})
    elif health.latency_ok_streak >= windows:
        _set_alert(ctx, health.device_id, "latency", False, now, {})


def evaluate_alerts(ctx: TenantContext, now: datetime) -> None:
    """Timer pass over every device of the tenant (the time-based rules need it), except revoked
    ones: their alerts were closed at revocation (``clear_device``) and stay closed."""
    revoked = {d.device_id for d in ctx.repo.all(Device, Device.status == "revoked", order_by=Device.id)}
    for health in ctx.repo.all(DeviceHealth, order_by=DeviceHealth.id):
        if health.device_id not in revoked:
            evaluate_device(ctx, health, now)


def clear_device(ctx: TenantContext, device_id: str) -> None:
    """A revoked device: its open alerts are closed."""
    now = ctx.now()
    for alert in ctx.repo.all(Alert, Alert.device_id == device_id, Alert.state == "open", order_by=Alert.id):
        alert.state = "closed"
        alert.closed_at = now


# --- queries ----------------------------------------------------------------------------------


def _time_criteria(column: Any, since: datetime | None, until: datetime | None) -> list[Any]:
    criteria = []
    if since is not None:
        criteria.append(column >= since)
    if until is not None:
        criteria.append(column < until)
    return criteria


def metrics_page(repo: TenantRepository, device_id: str, since: datetime | None, until: datetime | None,
                 after: int | None, limit: int) -> tuple[Sequence[MetricsSample], int | None]:
    return repo.page(MetricsSample, MetricsSample.device_id == device_id,
                     *_time_criteria(MetricsSample.ts, since, until), after=after, limit=limit,
                     id_column=MetricsSample.id)


def latency_page(repo: TenantRepository, device_id: str, since: datetime | None, until: datetime | None,
                 after: int | None, limit: int) -> tuple[Sequence[LatencyWindow], int | None]:
    return repo.page(LatencyWindow, LatencyWindow.device_id == device_id,
                     *_time_criteria(LatencyWindow.window_start, since, until), after=after, limit=limit,
                     id_column=LatencyWindow.id)


def events_page(repo: TenantRepository, device_id: str, since: datetime | None, until: datetime | None,
                after: int | None, limit: int) -> tuple[Sequence[DeviceEvent], int | None]:
    return repo.page(DeviceEvent, DeviceEvent.device_id == device_id,
                     *_time_criteria(DeviceEvent.occurred_at, since, until), after=after, limit=limit,
                     id_column=DeviceEvent.id)


def alerts_page(repo: TenantRepository, device_id: str | None, state: str | None, after: int | None,
                limit: int) -> tuple[Sequence[Alert], int | None]:
    criteria = []
    if device_id is not None:
        criteria.append(Alert.device_id == device_id)
    if state is not None:
        criteria.append(Alert.state == state)
    return repo.page(Alert, *criteria, after=after, limit=limit, id_column=Alert.id)
