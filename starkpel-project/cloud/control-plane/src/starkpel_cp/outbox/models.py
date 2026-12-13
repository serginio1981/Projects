"""Outbox: messages for the devices, written in the transaction that causes them and published
later by the MQTT bridge.

Not a tenant-owned table (the bridge drains it for every tenant): rows carry ``tenant_id``
explicitly, are written only through :func:`starkpel_cp.outbox.service.enqueue` with the tenant of
the caller's context, and are never exposed by the API.
"""

from __future__ import annotations

from datetime import datetime

from sqlalchemy import Boolean, Index, Integer, String, Text
from sqlalchemy.orm import Mapped, mapped_column

from ..db import Base, PkType, UTCDateTime


class OutboxMessage(Base):
    __tablename__ = "outbox_messages"
    __table_args__ = (
        Index("ix_outbox_messages_pending", "status", "id"),
        Index("ix_outbox_messages_device", "tenant_id", "device_id", "kind"),
    )

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    tenant_id: Mapped[str] = mapped_column(String(64), nullable=False)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False)
    kind: Mapped[str] = mapped_column(String(16), nullable=False)  # desired | command
    topic: Mapped[str] = mapped_column(String(256), nullable=False)
    schema: Mapped[str] = mapped_column(String(40), nullable=False)
    data: Mapped[str] = mapped_column(Text, nullable=False)  # JSON text of the envelope's 'data'
    retain: Mapped[bool] = mapped_column(Boolean, nullable=False)
    desired_version: Mapped[int | None] = mapped_column(Integer, nullable=True)
    cmd_id: Mapped[str | None] = mapped_column(String(36), nullable=True)
    expires_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    status: Mapped[str] = mapped_column(String(16), nullable=False, default="pending")
    # pending | published | superseded | expired
    created_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    published_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    attempts: Mapped[int] = mapped_column(Integer, nullable=False, default=0)
