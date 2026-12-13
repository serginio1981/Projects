"""Request and response models of OTA releases."""

from __future__ import annotations

from datetime import datetime
from typing import Literal

from pydantic import BaseModel, ConfigDict, Field

SEMVER = (r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?"
          r"(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$")


class OtaArtifact(BaseModel):
    model_config = ConfigDict(extra="forbid")

    name: str = Field(pattern=r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$")
    url: str = Field(pattern=r"^https://[!-~]+$", max_length=2048, description="https only (the control plane "
                     "never signs a plain-http release).")
    size_bytes: int = Field(ge=1, le=9007199254740991)
    sha256: str = Field(pattern=r"^[0-9a-f]{64}$")


class OtaReleaseCreate(BaseModel):
    model_config = ConfigDict(extra="forbid")

    channel: Literal["stable", "beta", "dev"]
    version: str = Field(pattern=SEMVER, max_length=64)
    target: str = Field(pattern=r"^[a-z0-9_]+(-[a-z0-9_.]+){1,4}$", max_length=64)
    artifacts: list[OtaArtifact] = Field(min_length=1, max_length=16)
    min_current_version: str | None = Field(default=None, pattern=SEMVER, max_length=64)
    allow_downgrade: bool = False
    not_after: datetime = Field(description="The device must not start the update at or after this instant.")


class OtaReleaseOut(BaseModel):
    release_id: str
    channel: str
    version: str
    target: str
    key_id: str
    not_after: datetime
    created_at: datetime
    envelope: dict[str, str] = Field(description="Signed envelope (payload: ota-manifest).")


class OtaReleasePage(BaseModel):
    items: list[OtaReleaseOut]
    next_cursor: str | None
