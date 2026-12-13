"""Device shadow (desired settings, last reported state) and case assignments."""

from __future__ import annotations

from datetime import datetime
from typing import Any

from sqlalchemy import JSON, Boolean, Index, Integer, String, UniqueConstraint
from sqlalchemy.orm import Mapped, mapped_column

from ..db import Base, PkType, UTCDateTime
from ..tenancy.scope import TenantOwned


class DeviceShadow(TenantOwned, Base):
    """One row per device: desired settings, the last composed desired document and its version,
    and the last ``reported`` document received."""

    __tablename__ = "device_shadows"
    __table_args__ = (UniqueConstraint("tenant_id", "device_id"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False)
    sim_quality: Mapped[str] = mapped_column(String(8), nullable=False, default="medium")
    telemetry_period_s: Mapped[int] = mapped_column(Integer, nullable=False, default=10)
    software_channel: Mapped[str] = mapped_column(String(8), nullable=False, default="stable")
    software_target_version: Mapped[str | None] = mapped_column(String(64), nullable=True)
    desired_version: Mapped[int] = mapped_column(Integer, nullable=False, default=0)
    desired_doc: Mapped[dict[str, Any] | None] = mapped_column(JSON, nullable=True)
    desired_updated_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    reported_doc: Mapped[dict[str, Any] | None] = mapped_column(JSON, nullable=True)
    reported_version: Mapped[int | None] = mapped_column(Integer, nullable=True)
    reported_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    row_version: Mapped[int] = mapped_column(Integer, nullable=False)

    __mapper_args__ = {"version_id_col": row_version}


class CaseAssignment(TenantOwned, Base):
    """A case version published to a device. Only ``active`` assignments are desired."""

    __tablename__ = "case_assignments"
    __table_args__ = (Index("ix_case_assignments_device", "tenant_id", "device_id", "active"),
                      Index("ix_case_assignments_case", "tenant_id", "case_id", "active"))

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False)
    case_id: Mapped[str] = mapped_column(String(36), nullable=False)
    case_version: Mapped[int] = mapped_column(Integer, nullable=False)
    manifest_sha256: Mapped[str] = mapped_column(String(64), nullable=False)
    active: Mapped[bool] = mapped_column(Boolean, nullable=False, default=True)
    assigned_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    assigned_by: Mapped[str] = mapped_column(String(128), nullable=False)
    ended_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    ended_by: Mapped[str | None] = mapped_column(String(128), nullable=True)
    end_reason: Mapped[str | None] = mapped_column(String(32), nullable=True)  # unassigned|withdrawn|archived|revoked


class WithdrawnCaseVersion(TenantOwned, Base):
    """A case version withdrawn while assigned to a device (listed in ``desired.withdrawn_cases``
    while a ticket issued for it on that device has not expired)."""

    __tablename__ = "withdrawn_case_versions"
    __table_args__ = (UniqueConstraint("tenant_id", "device_id", "case_id", "case_version"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False)
    case_id: Mapped[str] = mapped_column(String(36), nullable=False)
    case_version: Mapped[int] = mapped_column(Integer, nullable=False)
    withdrawn_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
