"""Index of rehearsal sessions. The original log lives in the object store, unmodified, under
``tenants/{tenant_id}/sessions/{session_id}/log.jsonl``; everything here is derived from it (and
from the ``session_ended`` anchor received over MQTT)."""

from __future__ import annotations

from datetime import datetime
from typing import Any

from sqlalchemy import JSON, BigInteger, Boolean, Float, Index, Integer, String, UniqueConstraint
from sqlalchemy.orm import Mapped, mapped_column

from ..db import Base, PkType, UTCDateTime
from ..tenancy.scope import TenantOwned


class SessionIndex(TenantOwned, Base):
    """``status`` (``docs/06-modelo-de-dominio.md`` section 4.7, plus ``awaiting_anchor``):
    ``announced`` (anchor received, no file yet), ``awaiting_anchor`` (complete chain, anchor not
    received yet), ``verified`` (complete and matching the anchor), ``verified_incomplete``
    (intact but incomplete; accepted, flagged), ``discrepant`` (intact chain that does not match
    the anchor; not taken as verified), ``deleted``."""

    __tablename__ = "sessions"
    __table_args__ = (
        UniqueConstraint("tenant_id", "session_id"),
        Index("ix_sessions_device", "tenant_id", "device_id"),
        Index("ix_sessions_case", "tenant_id", "case_id"),
    )

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    session_id: Mapped[str] = mapped_column(String(36), nullable=False)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False)
    status: Mapped[str] = mapped_column(String(24), nullable=False)
    # anchor (device event session_ended)
    anchor_event_id: Mapped[str | None] = mapped_column(String(36), nullable=True)
    anchor_record_count: Mapped[int | None] = mapped_column(BigInteger, nullable=True)
    anchor_last_record_sha256: Mapped[str | None] = mapped_column(String(64), nullable=True)
    anchor_status: Mapped[str] = mapped_column(String(16), nullable=False, default="pending")
    # file and chain verification
    log_sha256: Mapped[str | None] = mapped_column(String(64), nullable=True)
    log_bytes: Mapped[int | None] = mapped_column(BigInteger, nullable=True)
    storage_key: Mapped[str | None] = mapped_column(String(256), nullable=True)
    verdict: Mapped[str | None] = mapped_column(String(16), nullable=True)
    records: Mapped[int | None] = mapped_column(BigInteger, nullable=True)
    last_record_sha256: Mapped[str | None] = mapped_column(String(64), nullable=True)
    truncated_tail_bytes: Mapped[int | None] = mapped_column(BigInteger, nullable=True)
    schema_errors: Mapped[list[int] | None] = mapped_column(JSON, nullable=True)
    interpreted: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False)
    development: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False)
    flags: Mapped[list[str]] = mapped_column(JSON, nullable=False, default=list)
    # index (only when interpreted)
    case_id: Mapped[str | None] = mapped_column(String(36), nullable=True)
    case_version: Mapped[int | None] = mapped_column(Integer, nullable=True)
    manifest_sha256: Mapped[str | None] = mapped_column(String(64), nullable=True)
    ticket_id: Mapped[str | None] = mapped_column(String(36), nullable=True)
    operator: Mapped[str | None] = mapped_column(String(128), nullable=True)
    users: Mapped[list[str] | None] = mapped_column(JSON, nullable=True)
    started_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    ended_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    duration_s: Mapped[float | None] = mapped_column(Float, nullable=True)
    end_reason: Mapped[str | None] = mapped_column(String(16), nullable=True)
    tools_used: Mapped[list[str] | None] = mapped_column(JSON, nullable=True)
    removed_tet_count: Mapped[int | None] = mapped_column(BigInteger, nullable=True)
    removed_volume_mm3: Mapped[float | None] = mapped_column(Float, nullable=True)
    measurement_count: Mapped[int | None] = mapped_column(Integer, nullable=True)
    warnings: Mapped[dict[str, int] | None] = mapped_column(JSON, nullable=True)
    summary: Mapped[dict[str, Any] | None] = mapped_column(JSON, nullable=True)
    uploaded_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    created_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
