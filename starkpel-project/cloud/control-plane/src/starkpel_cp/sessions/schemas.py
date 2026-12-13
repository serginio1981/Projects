"""Response models of rehearsal sessions."""

from __future__ import annotations

from datetime import datetime
from typing import Any

from pydantic import BaseModel, Field


class ChainVerdictOut(BaseModel):
    verdict: str
    records: int
    last_record_sha256: str | None
    truncated_tail_bytes: int
    first_broken_seq: int | None
    line: int | None
    reason: str | None
    schema_errors: list[int]


class SessionOut(BaseModel):
    session_id: str
    device_id: str
    status: str = Field(description="announced | awaiting_anchor | verified | verified_incomplete | discrepant")
    anchor_status: str = Field(description="pending | matched | mismatch")
    verdict: str | None
    records: int | None
    last_record_sha256: str | None
    truncated_tail_bytes: int | None
    schema_errors: list[int] | None
    interpreted: bool = Field(description="False when the log has schema errors or an unknown format: it is "
                              "stored but not indexed or summarised.")
    development: bool = Field(description="Ticket null or bundle signature not verified (development "
                              "configuration).")
    flags: list[str]
    log_sha256: str | None
    log_bytes: int | None
    case_id: str | None
    case_version: int | None
    manifest_sha256: str | None
    ticket_id: str | None
    operator: str | None
    users: list[str] | None
    started_at: datetime | None
    ended_at: datetime | None
    duration_s: float | None
    end_reason: str | None
    tools_used: list[str] | None
    removed_tet_count: int | None
    removed_volume_mm3: float | None
    measurement_count: int | None
    warnings: dict[str, int] | None
    uploaded_at: datetime | None


class SessionPage(BaseModel):
    items: list[SessionOut]
    next_cursor: str | None


class UploadOut(BaseModel):
    session: SessionOut
    chain: ChainVerdictOut


class PlanSummaryOut(BaseModel):
    session_id: str
    summary: dict[str, Any] = Field(description="Derived only from the log records; contains no assessment.")
