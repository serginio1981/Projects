"""Verified bundles. A bundle is immutable once stored; its relation to the case (current or
replaced) is derived from ``Case.current_manifest_sha256``."""

from __future__ import annotations

from datetime import datetime
from typing import Any

from sqlalchemy import JSON, BigInteger, Index, Integer, String, UniqueConstraint
from sqlalchemy.orm import Mapped, mapped_column

from ..db import Base, PkType, UTCDateTime
from ..tenancy.scope import TenantOwned


class Bundle(TenantOwned, Base):
    __tablename__ = "bundles"
    __table_args__ = (
        UniqueConstraint("tenant_id", "manifest_sha256"),
        UniqueConstraint("tenant_id", "case_id", "case_version"),
        Index("ix_bundles_case", "tenant_id", "case_id"),
    )

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    case_id: Mapped[str] = mapped_column(String(36), nullable=False)
    manifest_sha256: Mapped[str] = mapped_column(String(64), nullable=False)
    case_version: Mapped[int] = mapped_column(Integer, nullable=False)
    key_id: Mapped[str] = mapped_column(String(64), nullable=False)
    source_kind: Mapped[str] = mapped_column(String(32), nullable=False)
    synthetic: Mapped[bool] = mapped_column(nullable=False)
    manifest_bytes: Mapped[int] = mapped_column(Integer, nullable=False)
    total_bytes: Mapped[int] = mapped_column(BigInteger, nullable=False)
    storage_prefix: Mapped[str] = mapped_column(String(256), nullable=False)
    uploaded_by: Mapped[str] = mapped_column(String(128), nullable=False)
    uploaded_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)


class BundleBlob(TenantOwned, Base):
    __tablename__ = "bundle_blobs"
    __table_args__ = (UniqueConstraint("tenant_id", "manifest_sha256", "name"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    manifest_sha256: Mapped[str] = mapped_column(String(64), nullable=False)
    name: Mapped[str] = mapped_column(String(64), nullable=False)
    dtype: Mapped[str] = mapped_column(String(8), nullable=False)
    shape: Mapped[list[Any]] = mapped_column(JSON, nullable=False)
    byte_length: Mapped[int] = mapped_column(BigInteger, nullable=False)
    sha256: Mapped[str] = mapped_column(String(64), nullable=False)
