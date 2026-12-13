"""Request and response models of the device shadow and of case assignments."""

from __future__ import annotations

from datetime import datetime
from typing import Any, Literal

from pydantic import BaseModel, ConfigDict, Field

SEMVER = (r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?"
          r"(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$")


class DesiredSettingsUpdate(BaseModel):
    """Settings part of ``desired`` (``tenant_admin``). Absent members are left unchanged;
    ``software_target_version: null`` clears the target."""

    model_config = ConfigDict(extra="forbid")

    sim_quality: Literal["low", "medium", "high"] | None = None
    telemetry_period_s: int | None = Field(default=None, ge=1, le=3600)
    software_channel: Literal["stable", "beta", "dev"] | None = None
    software_target_version: str | None = Field(default=None, pattern=SEMVER, max_length=64)


class CaseAssignmentCreate(BaseModel):
    model_config = ConfigDict(extra="forbid")

    case_id: str = Field(pattern=r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")


class AssignmentOut(BaseModel):
    device_id: str
    case_id: str
    case_version: int
    manifest_sha256: str
    active: bool
    assigned_at: datetime
    assigned_by: str
    ended_at: datetime | None
    end_reason: str | None


class ShadowOut(BaseModel):
    device_id: str
    desired: dict[str, Any] | None = Field(description="Last desired document (shadow-desired/1 data).")
    desired_version: int
    desired_updated_at: datetime | None
    reported: dict[str, Any] | None = Field(description="Last reported document received (shadow-reported/1).")
    reported_at: datetime | None
    pending: list[dict[str, Any]] = Field(description="What reported does not yet reflect of desired.")
    row_version: int
