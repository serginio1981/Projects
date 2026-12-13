"""Device registry: tables, enrollment tokens, client certificates, the tenant CA and used
proof-of-possession assertions. Every table is tenant-owned."""

from __future__ import annotations

from datetime import datetime

from sqlalchemy import Integer, String, Text, UniqueConstraint
from sqlalchemy.orm import Mapped, mapped_column

from ..db import Base, PkType, UTCDateTime
from ..tenancy.scope import TenantOwned

#: Device status: ``registered`` (no certificate yet), ``active`` (enrolled), ``revoked`` (final).
DEVICE_STATUSES = ("registered", "active", "revoked")


class Device(TenantOwned, Base):
    """A table of a tenant. ``device_id`` is a safe MQTT topic level and the certificate CN."""

    __tablename__ = "devices"
    __table_args__ = (UniqueConstraint("tenant_id", "device_id"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False)
    display_name: Mapped[str | None] = mapped_column(String(120), nullable=True)
    status: Mapped[str] = mapped_column(String(16), nullable=False, default="registered")
    created_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    created_by: Mapped[str] = mapped_column(String(128), nullable=False)
    enrolled_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    revoked_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    revoked_by: Mapped[str | None] = mapped_column(String(128), nullable=True)
    revoke_reason: Mapped[str | None] = mapped_column(String(500), nullable=True)
    row_version: Mapped[int] = mapped_column(Integer, nullable=False)

    __mapper_args__ = {"version_id_col": row_version}


class EnrollmentToken(TenantOwned, Base):
    """A one-time enrollment token. Only the SHA-256 of its secret part is stored."""

    __tablename__ = "enrollment_tokens"
    __table_args__ = (UniqueConstraint("tenant_id", "token_id"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    token_id: Mapped[str] = mapped_column(String(32), nullable=False)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False, index=True)
    secret_sha256: Mapped[str] = mapped_column(String(64), nullable=False)
    status: Mapped[str] = mapped_column(String(16), nullable=False, default="active")  # active|used|invalidated
    expires_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    created_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    created_by: Mapped[str] = mapped_column(String(128), nullable=False)
    used_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)


class DeviceCertificate(TenantOwned, Base):
    """A client certificate issued to a device by the tenant CA."""

    __tablename__ = "device_certificates"
    __table_args__ = (UniqueConstraint("tenant_id", "fingerprint_sha256"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False, index=True)
    serial_hex: Mapped[str] = mapped_column(String(40), nullable=False)
    fingerprint_sha256: Mapped[str] = mapped_column(String(64), nullable=False)
    key_algorithm: Mapped[str] = mapped_column(String(16), nullable=False)
    certificate_pem: Mapped[str] = mapped_column(Text, nullable=False)
    not_before: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    not_after: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    status: Mapped[str] = mapped_column(String(16), nullable=False, default="active")  # active|revoked
    issued_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    revoked_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)


class DeviceCA(TenantOwned, Base):
    """The device certificate authority of a tenant (its private key stays in the key provider)."""

    __tablename__ = "device_cas"
    __table_args__ = (UniqueConstraint("tenant_id"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    key_ref: Mapped[str] = mapped_column(String(160), nullable=False)
    certificate_pem: Mapped[str] = mapped_column(Text, nullable=False)
    fingerprint_sha256: Mapped[str] = mapped_column(String(64), nullable=False)
    created_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    not_after: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)


class DeviceAssertion(TenantOwned, Base):
    """``jti`` of a proof-of-possession assertion already exchanged (replay protection)."""

    __tablename__ = "device_assertions"
    __table_args__ = (UniqueConstraint("tenant_id", "device_id", "jti"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    device_id: Mapped[str] = mapped_column(String(64), nullable=False)
    jti: Mapped[str] = mapped_column(String(128), nullable=False)
    expires_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
