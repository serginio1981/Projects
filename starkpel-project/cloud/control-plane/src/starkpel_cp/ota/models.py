"""OTA releases. Platform-level table (not tenant owned): a release of the edge software is the same
for every tenant; tenants only choose channel and target version in each device's shadow."""

from __future__ import annotations

from datetime import datetime

from sqlalchemy import String, Text, UniqueConstraint
from sqlalchemy.orm import Mapped, mapped_column

from ..db import Base, PkType, UTCDateTime


class OtaRelease(Base):
    __tablename__ = "ota_releases"
    __table_args__ = (UniqueConstraint("release_id"), UniqueConstraint("channel", "version"))

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    release_id: Mapped[str] = mapped_column(String(36), nullable=False)
    channel: Mapped[str] = mapped_column(String(16), nullable=False)
    version: Mapped[str] = mapped_column(String(64), nullable=False)
    target: Mapped[str] = mapped_column(String(64), nullable=False)
    key_id: Mapped[str] = mapped_column(String(64), nullable=False)
    envelope: Mapped[str] = mapped_column(Text, nullable=False)  # JSON text of the signed envelope
    not_after: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    created_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    created_by: Mapped[str] = mapped_column(String(128), nullable=False)
