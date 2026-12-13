"""Request and response models of the device registry, enrollment and device tokens."""

from __future__ import annotations

from datetime import datetime
from typing import Literal

from pydantic import BaseModel, ConfigDict, Field

TOPIC_ID = r"^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$"


class _Strict(BaseModel):
    model_config = ConfigDict(extra="forbid")


class DeviceCreate(_Strict):
    device_id: str | None = Field(default=None, pattern=TOPIC_ID,
                                  description="Optional; the control plane generates a UUID when absent.")
    display_name: str | None = Field(default=None, min_length=1, max_length=120)


class DeviceRevoke(_Strict):
    reason: str = Field(min_length=1, max_length=500, description="Why the device is revoked (no patient data).")


class EnrollmentTokenCreate(_Strict):
    ttl_s: int | None = Field(default=None, ge=60, le=7 * 24 * 3600)


class EnrollmentTokenOut(BaseModel):
    token: str = Field(description="Shown once; only its hash is stored.")
    token_id: str
    device_id: str
    expires_at: datetime


class CertificateOut(BaseModel):
    serial_hex: str
    fingerprint_sha256: str
    key_algorithm: str
    not_before: datetime
    not_after: datetime


class PresenceOut(BaseModel):
    status: str
    reason: str
    since: datetime
    connected_at: datetime | None


class DeviceOut(BaseModel):
    device_id: str
    display_name: str | None
    status: Literal["registered", "active", "revoked"]
    created_at: datetime
    enrolled_at: datetime | None
    revoked_at: datetime | None
    certificate: CertificateOut | None
    presence: PresenceOut | None
    row_version: int


class DevicePage(BaseModel):
    items: list[DeviceOut]
    next_cursor: str | None


class EnrollRequest(_Strict):
    enrollment_token: str = Field(min_length=1, max_length=256)
    csr_pem: str = Field(min_length=1, max_length=16384, description="PKCS#10 request in PEM.")


class TrustedKeyOut(BaseModel):
    key_id: str
    algorithm: Literal["ed25519"]
    public_key_hex: str
    usages: list[Literal["bundle", "ticket", "ota"]]


class MqttInfo(BaseModel):
    client_id: str
    topic_prefix: str


class TokenEndpointInfo(BaseModel):
    path: str
    assertion_audience: str
    assertion_max_lifetime_s: int


class EnrollResponse(BaseModel):
    tenant_id: str
    device_id: str
    certificate_pem: str
    ca_certificates_pem: list[str]
    trust_store: list[TrustedKeyOut]
    mqtt: MqttInfo
    device_token: TokenEndpointInfo


class TokenRequest(_Strict):
    assertion: str = Field(min_length=1, max_length=16384,
                           description="JWT signed with the device key; header x5t#S256 names the certificate.")


class TokenResponse(BaseModel):
    access_token: str
    token_type: Literal["Bearer"] = "Bearer"  # noqa: S105 - a token type name
    expires_in: int
