"""HTTP routes of telemetry series, device events and alerts (read only; ingestion is the bridge's)."""

from __future__ import annotations

from datetime import datetime
from typing import Annotated, Literal

from fastapi import APIRouter, Depends, Query

from ..api.http import problem_responses, tenant_context
from ..api.pagination import PageParams, decode_cursor, encode_cursor, page_params
from ..context import TenantContext
from ..devices.service import get_device
from ..errors import bad_request
from . import service
from .schemas import (
    AlertOut,
    AlertPage,
    DeviceEventOut,
    DeviceEventPage,
    LatencyPage,
    LatencyWindowOut,
    MetricsPage,
    MetricsSampleOut,
)

router = APIRouter(prefix="/api/v1", tags=["telemetry"])

Since = Annotated[datetime | None, Query(description="Inclusive lower bound (RFC 3339 with zone).")]
Until = Annotated[datetime | None, Query(description="Exclusive upper bound (RFC 3339 with zone).")]


def _check_range(since: datetime | None, until: datetime | None) -> None:
    for value in (since, until):
        if value is not None and value.tzinfo is None:
            raise bad_request("invalid_time", "times must carry a time zone")


@router.get("/devices/{device_id}/telemetry/metrics", response_model=MetricsPage, responses=problem_responses(400, 404))
def list_metrics(device_id: str, ctx: TenantContext = Depends(tenant_context), page: PageParams = Depends(page_params),
                 since: Since = None, until: Until = None) -> MetricsPage:
    get_device(ctx.repo, device_id)
    _check_range(since, until)
    rows, after = service.metrics_page(ctx.repo, device_id, since, until, decode_cursor("metrics", page.cursor),
                                       page.limit)
    return MetricsPage(items=[MetricsSampleOut(boot_id=r.boot_id, seq=r.seq, ts=r.ts, received_at=r.received_at,
                                               data=r.data) for r in rows],
                       next_cursor=encode_cursor("metrics", after))


@router.get("/devices/{device_id}/telemetry/latency", response_model=LatencyPage, responses=problem_responses(400, 404))
def list_latency(device_id: str, ctx: TenantContext = Depends(tenant_context), page: PageParams = Depends(page_params),
                 since: Since = None, until: Until = None) -> LatencyPage:
    get_device(ctx.repo, device_id)
    _check_range(since, until)
    rows, after = service.latency_page(ctx.repo, device_id, since, until, decode_cursor("latency", page.cursor),
                                       page.limit)
    return LatencyPage(items=[LatencyWindowOut(
        boot_id=r.boot_id, seq=r.seq, window_start=r.window_start, window_s=r.window_s, session_id=r.session_id,
        runtime_p95_us=r.runtime_p95_us, device_target_met=r.device_target_met, exceeds_target=r.exceeds_target,
        received_at=r.received_at, data=r.data) for r in rows],
        threshold_p95_us=ctx.container.settings.latency_target_p95_us, next_cursor=encode_cursor("latency", after))


@router.get("/devices/{device_id}/events", response_model=DeviceEventPage, responses=problem_responses(400, 404))
def list_events(device_id: str, ctx: TenantContext = Depends(tenant_context), page: PageParams = Depends(page_params),
                since: Since = None, until: Until = None) -> DeviceEventPage:
    get_device(ctx.repo, device_id)
    _check_range(since, until)
    rows, after = service.events_page(ctx.repo, device_id, since, until, decode_cursor("event", page.cursor),
                                      page.limit)
    return DeviceEventPage(items=[DeviceEventOut(event_id=r.event_id, event=r.event, occurred_at=r.occurred_at,
                                                 received_at=r.received_at, session_id=r.session_id, data=r.data)
                                  for r in rows], next_cursor=encode_cursor("event", after))


@router.get("/alerts", response_model=AlertPage, responses=problem_responses(400))
def list_alerts(ctx: TenantContext = Depends(tenant_context), page: PageParams = Depends(page_params),
                device_id: Annotated[str | None, Query(max_length=64)] = None,
                state: Annotated[Literal["open", "closed"] | None, Query()] = None) -> AlertPage:
    rows, after = service.alerts_page(ctx.repo, device_id, state, decode_cursor("alert", page.cursor), page.limit)
    return AlertPage(items=[AlertOut(alert_id=a.alert_id, device_id=a.device_id, kind=a.kind, state=a.state,
                                     opened_at=a.opened_at, closed_at=a.closed_at, detail=a.detail) for a in rows],
                     next_cursor=encode_cursor("alert", after))
