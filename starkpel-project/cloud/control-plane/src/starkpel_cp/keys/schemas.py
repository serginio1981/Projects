"""Request and response models of the signing-key trust store."""

from __future__ import annotations

from datetime import datetime
from typing import Literal

from pydantic import BaseModel, ConfigDict, Field

from .models import SigningKey

KEY_ID = r"^[A-Za-z0-9][A-Za-z0-9._:-]{0,63}$"


class SigningKeyCreate(BaseModel):
    """Same fields as the ``<name>.pub.json`` file the case-preparation pipeline writes."""

    model_config = ConfigDict(extra="forbid")
    key_id: str = Field(pattern=KEY_ID)
    algorithm: Literal["ed25519"]
    public_key_hex: str = Field(pattern=r"^[0-9a-f]{64}$", description="Raw 32-byte public key, lowercase hex.")
    usage: list[Literal["bundle"]] = Field(default_factory=lambda: ["bundle"], min_length=1, max_length=1)


class SigningKeyRevoke(BaseModel):
    model_config = ConfigDict(extra="forbid")
    reason: str = Field(min_length=1, max_length=500)


class SigningKeyOut(BaseModel):
    key_id: str
    algorithm: str
    usage: list[str]
    public_key_hex: str
    status: Literal["active", "revoked"]
    created_at: datetime
    created_by: str
    revoked_at: datetime | None
    revoked_by: str | None
    revoke_reason: str | None
    row_version: int

    @classmethod
    def of(cls, key: SigningKey) -> SigningKeyOut:
        return cls(key_id=key.key_id, algorithm=key.algorithm, usage=[key.usage], public_key_hex=key.public_key_hex,
                   status=key.status, created_at=key.created_at, created_by=key.created_by,  # type: ignore[arg-type]
                   revoked_at=key.revoked_at, revoked_by=key.revoked_by, revoke_reason=key.revoke_reason,
                   row_version=key.row_version)


class SigningKeyPage(BaseModel):
    items: list[SigningKeyOut]
    next_cursor: str | None
