"""Trust store of bundle-signing public keys, one per tenant."""

from __future__ import annotations

from datetime import datetime

from sqlalchemy import Integer, String, UniqueConstraint
from sqlalchemy.orm import Mapped, mapped_column

from ..db import Base, PkType, UTCDateTime
from ..tenancy.scope import TenantOwned


class SigningKey(TenantOwned, Base):
    """An Ed25519 public key trusted to sign the tenant's case bundles while ``active``."""

    __tablename__ = "signing_keys"
    __table_args__ = (
        UniqueConstraint("tenant_id", "key_id"),
        UniqueConstraint("tenant_id", "public_key_hex"),
    )

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    key_id: Mapped[str] = mapped_column(String(64), nullable=False)
    algorithm: Mapped[str] = mapped_column(String(16), nullable=False, default="ed25519")
    usage: Mapped[str] = mapped_column(String(16), nullable=False, default="bundle")
    public_key_hex: Mapped[str] = mapped_column(String(64), nullable=False)
    status: Mapped[str] = mapped_column(String(16), nullable=False, default="active")
    created_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    created_by: Mapped[str] = mapped_column(String(128), nullable=False)
    revoked_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    revoked_by: Mapped[str | None] = mapped_column(String(128), nullable=True)
    revoke_reason: Mapped[str | None] = mapped_column(String(500), nullable=True)
    row_version: Mapped[int] = mapped_column(Integer, nullable=False)

    __mapper_args__ = {"version_id_col": row_version}
