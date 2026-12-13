"""Deletion records: what was deleted, by whom and whether the stored objects are gone. They hold
identifiers and hashes only, never case content."""

from __future__ import annotations

from datetime import datetime

from sqlalchemy import JSON, Integer, String, UniqueConstraint
from sqlalchemy.orm import Mapped, mapped_column

from ..db import Base, PkType, UTCDateTime
from ..tenancy.scope import TenantOwned


class DeletionRecord(TenantOwned, Base):
    __tablename__ = "deletion_records"
    __table_args__ = (UniqueConstraint("tenant_id", "resource_type", "resource_id"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    resource_type: Mapped[str] = mapped_column(String(32), nullable=False)
    resource_id: Mapped[str] = mapped_column(String(64), nullable=False)
    requested_by: Mapped[str] = mapped_column(String(128), nullable=False)
    requested_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    reason: Mapped[str] = mapped_column(String(32), nullable=False)
    manifest_sha256s: Mapped[list[str]] = mapped_column(JSON, nullable=False)
    storage_prefixes: Mapped[list[str]] = mapped_column(JSON, nullable=False)
    physical_status: Mapped[str] = mapped_column(String(16), nullable=False, default="pending")
    attempts: Mapped[int] = mapped_column(Integer, nullable=False, default=0)
    completed_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    row_version: Mapped[int] = mapped_column(Integer, nullable=False)

    __mapper_args__ = {"version_id_col": row_version}
