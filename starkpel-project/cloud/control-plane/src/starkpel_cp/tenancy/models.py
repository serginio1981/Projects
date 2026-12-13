"""Tenant registry. ``Tenant`` is platform data, not tenant-owned data."""

from __future__ import annotations

from datetime import datetime

from sqlalchemy import Integer, String
from sqlalchemy.orm import Mapped, mapped_column

from ..db import Base, PkType, UTCDateTime

#: Provisional design targets for rehearsal-ticket validity (RNF-45): 72 h by default, 7 days at most.
DEFAULT_TICKET_VALIDITY_S = 72 * 3600
MAX_TICKET_VALIDITY_S = 7 * 24 * 3600


class Tenant(Base):
    """A tenant (one hospital). Its identifier is a safe MQTT topic level and path segment."""

    __tablename__ = "tenants"

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    tenant_id: Mapped[str] = mapped_column(String(64), unique=True, nullable=False)
    display_name: Mapped[str] = mapped_column(String(120), nullable=False)
    status: Mapped[str] = mapped_column(String(16), nullable=False, default="active")
    ticket_validity_default_s: Mapped[int] = mapped_column(Integer, nullable=False, default=DEFAULT_TICKET_VALIDITY_S)
    ticket_validity_max_s: Mapped[int] = mapped_column(Integer, nullable=False, default=MAX_TICKET_VALIDITY_S)
    created_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    created_by: Mapped[str] = mapped_column(String(128), nullable=False)
    updated_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    row_version: Mapped[int] = mapped_column(Integer, nullable=False)

    __mapper_args__ = {"version_id_col": row_version}
