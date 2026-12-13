"""Telemetry time series in relational tables, device events, the health state the alerts are
evaluated on, and the alerts themselves. All tenant-owned; indexed by tenant, device and time."""

from __future__ import annotations

from datetime import datetime
from typing import Any

from sqlalchemy import JSON, Boolean, Index, Integer, String, UniqueConstraint
from sqlalchemy.orm import Mapped, mapped_column

from ..db import Base, PkType, UTCDateTime
from ..tenancy.scope import TenantOwned


class DeviceHealth(TenantOwned, Base):
    """Presence and the running state of the alert rules of one device."""

    __tablename__ = "device_health"
    __table_args__ = (UniqueConstraint("tenant_id", "device_id"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False)
    presence_status: Mapped[str | None] = mapped_column(String(8), nullable=True)  # online | offline
    presence_reason: Mapped[str | None] = mapped_column(String(24), nullable=True)
    presence_connected_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    presence_boot_id: Mapped[str | None] = mapped_column(String(36), nullable=True)
    presence_since: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)  # cloud receive time
    agent_version: Mapped[str | None] = mapped_column(String(64), nullable=True)
    peripheral_connected: Mapped[bool | None] = mapped_column(Boolean, nullable=True)
    peripheral_alarm_raised: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False)
    peripheral_down_since: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    latency_exceed_streak: Mapped[int] = mapped_column(Integer, nullable=False, default=0)
    latency_ok_streak: Mapped[int] = mapped_column(Integer, nullable=False, default=0)


class MetricsSample(TenantOwned, Base):
    __tablename__ = "telemetry_metrics"
    __table_args__ = (UniqueConstraint("tenant_id", "device_id", "boot_id", "seq"),
                      Index("ix_telemetry_metrics_time", "tenant_id", "device_id", "ts"))

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False)
    boot_id: Mapped[str] = mapped_column(String(36), nullable=False)
    seq: Mapped[int] = mapped_column(PkType, nullable=False)
    ts: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    received_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    data: Mapped[dict[str, Any]] = mapped_column(JSON, nullable=False)


class LatencyWindow(TenantOwned, Base):
    __tablename__ = "telemetry_latency"
    __table_args__ = (UniqueConstraint("tenant_id", "device_id", "boot_id", "seq"),
                      Index("ix_telemetry_latency_time", "tenant_id", "device_id", "window_start"))

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False)
    boot_id: Mapped[str] = mapped_column(String(36), nullable=False)
    seq: Mapped[int] = mapped_column(PkType, nullable=False)
    window_start: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    window_s: Mapped[int] = mapped_column(Integer, nullable=False)
    session_id: Mapped[str | None] = mapped_column(String(36), nullable=True)
    runtime_p95_us: Mapped[int | None] = mapped_column(PkType, nullable=True)
    device_target_met: Mapped[bool | None] = mapped_column(Boolean, nullable=True)
    #: Cloud evaluation against ``latency_target_p95_us``; None without samples or without a session.
    exceeds_target: Mapped[bool | None] = mapped_column(Boolean, nullable=True)
    received_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    data: Mapped[dict[str, Any]] = mapped_column(JSON, nullable=False)


class DeviceEvent(TenantOwned, Base):
    __tablename__ = "device_events"
    __table_args__ = (UniqueConstraint("tenant_id", "device_id", "event_id"),
                      Index("ix_device_events_time", "tenant_id", "device_id", "occurred_at"))

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False)
    event_id: Mapped[str] = mapped_column(String(36), nullable=False)
    event: Mapped[str] = mapped_column(String(24), nullable=False)
    occurred_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    received_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    session_id: Mapped[str | None] = mapped_column(String(36), nullable=True)
    data: Mapped[dict[str, Any]] = mapped_column(JSON, nullable=False)


class Alert(TenantOwned, Base):
    """An alert of a device. At most one ``open`` alert per device and kind."""

    __tablename__ = "alerts"
    __table_args__ = (UniqueConstraint("tenant_id", "alert_id"),
                      Index("ix_alerts_open", "tenant_id", "device_id", "kind", "state"))

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    alert_id: Mapped[str] = mapped_column(String(36), nullable=False)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False)
    kind: Mapped[str] = mapped_column(String(40), nullable=False)
    state: Mapped[str] = mapped_column(String(8), nullable=False)  # open | closed
    opened_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    closed_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    detail: Mapped[dict[str, Any]] = mapped_column(JSON, nullable=False)
