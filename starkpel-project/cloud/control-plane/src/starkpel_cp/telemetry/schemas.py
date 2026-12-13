"""Response models of telemetry, events and alerts."""

from __future__ import annotations

from datetime import datetime
from typing import Any

from pydantic import BaseModel, Field


class MetricsSampleOut(BaseModel):
    boot_id: str
    seq: int
    ts: datetime = Field(description="Creation time on the device (envelope ts).")
    received_at: datetime
    data: dict[str, Any] = Field(description="telemetry-metrics/1 data as received.")


class MetricsPage(BaseModel):
    items: list[MetricsSampleOut]
    next_cursor: str | None


class LatencyWindowOut(BaseModel):
    boot_id: str
    seq: int
    window_start: datetime
    window_s: int
    session_id: str | None
    runtime_p95_us: int | None = Field(description="p95 of ingress_to_frame_emit in the window, when present.")
    device_target_met: bool | None
    exceeds_target: bool | None = Field(description="runtime_p95_us above the configured threshold "
                                        "(provisional design target).")
    received_at: datetime
    data: dict[str, Any]


class LatencyPage(BaseModel):
    items: list[LatencyWindowOut]
    threshold_p95_us: int = Field(description="Configured threshold (provisional design target, not a measurement).")
    next_cursor: str | None


class DeviceEventOut(BaseModel):
    event_id: str
    event: str
    occurred_at: datetime
    received_at: datetime
    session_id: str | None
    data: dict[str, Any]


class DeviceEventPage(BaseModel):
    items: list[DeviceEventOut]
    next_cursor: str | None


class AlertOut(BaseModel):
    alert_id: str
    device_id: str
    kind: str = Field(description="latency | presence | peripheral")
    state: str = Field(description="open | closed")
    opened_at: datetime
    closed_at: datetime | None
    detail: dict[str, Any]


class AlertPage(BaseModel):
    items: list[AlertOut]
    next_cursor: str | None
