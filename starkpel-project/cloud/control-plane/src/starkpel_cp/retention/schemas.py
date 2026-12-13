"""Response models of the retention module."""

from __future__ import annotations

from datetime import datetime
from typing import Literal

from pydantic import BaseModel

from .models import DeletionRecord

#: Why a case is deleted (UC-35). A closed list, so that the audit log never holds free text.
DeletionReason = Literal["retention_period_ended", "consent_withdrawn", "created_in_error", "data_minimisation",
                         "other"]


class DeletionOut(BaseModel):
    resource_type: str
    resource_id: str
    requested_by: str
    requested_at: datetime
    reason: DeletionReason
    manifest_sha256s: list[str]
    physical_status: Literal["pending", "done"]
    attempts: int
    completed_at: datetime | None

    @classmethod
    def of(cls, record: DeletionRecord) -> DeletionOut:
        return cls(resource_type=record.resource_type, resource_id=record.resource_id,
                   requested_by=record.requested_by, requested_at=record.requested_at,
                   reason=record.reason,  # type: ignore[arg-type]
                   manifest_sha256s=list(record.manifest_sha256s),
                   physical_status=record.physical_status,  # type: ignore[arg-type]
                   attempts=record.attempts, completed_at=record.completed_at)


class DeletionPage(BaseModel):
    items: list[DeletionOut]
    next_cursor: str | None
