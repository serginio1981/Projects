"""Commands sent to a device and the device's answers."""

from __future__ import annotations

from datetime import datetime
from typing import Any

from sqlalchemy import JSON, Index, String, UniqueConstraint
from sqlalchemy.orm import Mapped, mapped_column

from ..db import Base, PkType, UTCDateTime
from ..tenancy.scope import TenantOwned


class Command(TenantOwned, Base):
    """``status``: ``pending`` (queued or sent, no answer yet), the device statuses ``accepted``,
    ``rejected``, ``succeeded``, ``failed``, ``expired``, and two statuses of the cloud:
    ``no_response`` (no terminal answer by ``expires_at`` plus a grace period) and ``cancelled``
    (the device was revoked before answering)."""

    __tablename__ = "commands"
    __table_args__ = (
        UniqueConstraint("tenant_id", "cmd_id"),
        Index("ix_commands_device", "tenant_id", "device_id"),
        Index("ix_commands_status", "status", "expires_at"),
    )

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    cmd_id: Mapped[str] = mapped_column(String(36), nullable=False)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False)
    name: Mapped[str] = mapped_column(String(32), nullable=False)
    params: Mapped[dict[str, Any]] = mapped_column(JSON, nullable=False)
    issued_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    expires_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    issued_by: Mapped[str] = mapped_column(String(128), nullable=False)
    status: Mapped[str] = mapped_column(String(16), nullable=False, default="pending")
    detail: Mapped[dict[str, Any] | None] = mapped_column(JSON, nullable=True)
    accepted_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    finished_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    updated_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
