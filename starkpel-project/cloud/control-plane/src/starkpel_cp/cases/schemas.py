"""Request and response models of the cases module."""

from __future__ import annotations

from datetime import datetime
from typing import Any, Literal

from pydantic import BaseModel, ConfigDict, Field, model_validator

UUID = r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"
SHA256 = r"^[0-9a-f]{64}$"
State = Literal["draft", "deidentified", "modeled", "qc_passed", "clinically_approved", "published", "withdrawn",
                "archived"]


class CaseCreate(BaseModel):
    model_config = ConfigDict(extra="forbid")
    case_id: str | None = Field(
        default=None, pattern=UUID, description="Lowercase UUID written into the manifest; generated if absent."
    )
    title: str = Field(min_length=1, max_length=200, description="Must not identify a patient.")


class CaseUpdate(BaseModel):
    model_config = ConfigDict(extra="forbid")
    title: str = Field(min_length=1, max_length=200)


class SourceRegistration(BaseModel):
    """Origin of the case: a synthetic declaration, or a de-identification attestation."""

    model_config = ConfigDict(extra="forbid")
    kind: Literal["synthetic_phantom", "deidentified_study"]
    deid_attestation: dict[str, Any] | None = Field(
        default=None, description="deid-attestation document; required for deidentified_study, null otherwise.")


class QcReviewCreate(BaseModel):
    model_config = ConfigDict(extra="forbid")
    manifest_sha256: str = Field(pattern=SHA256, description="Must be the current bundle of the case.")
    outcome: Literal["pass", "reject"]
    comment: str | None = Field(default=None, max_length=1000)


class ApprovalCreate(BaseModel):
    model_config = ConfigDict(extra="forbid")
    manifest_sha256: str = Field(pattern=SHA256, description="Must be the current bundle of the case.")
    decision: Literal["approved", "rejected"]
    scope_note: str | None = Field(default=None, min_length=1, max_length=1000,
                                   description="What the approval covers and what it does not; required to approve.")
    comment: str | None = Field(default=None, max_length=1000)

    @model_validator(mode="after")
    def _scope_note_when_approved(self) -> ApprovalCreate:
        if self.decision == "approved" and self.scope_note is None:
            raise ValueError("scope_note is required to approve")
        return self


class WithdrawRequest(BaseModel):
    model_config = ConfigDict(extra="forbid")
    reason: str = Field(min_length=1, max_length=1000)


class QcReviewOut(BaseModel):
    manifest_sha256: str
    reviewer_id: str
    outcome: Literal["pass", "reject"]
    comment: str | None
    at: datetime


class ApprovalOut(BaseModel):
    manifest_sha256: str
    case_version: int
    approver_id: str
    decision: Literal["approved", "rejected"]
    scope_note: str | None
    comment: str | None
    at: datetime


class CurrentBundleOut(BaseModel):
    manifest_sha256: str
    case_version: int
    uploaded_by: str
    uploaded_at: datetime


class CaseOut(BaseModel):
    case_id: str
    title: str
    state: State
    source_kind: Literal["synthetic_phantom", "deidentified_study"] | None
    deid_attestation_id: str | None
    current_bundle: CurrentBundleOut | None
    current_qc_review: QcReviewOut | None = Field(description="Passing review of the current bundle, if any.")
    current_approval: ApprovalOut | None = Field(description="Approval of the current bundle, while it holds.")
    allowed_actions: list[str]
    created_at: datetime
    created_by: str
    updated_at: datetime
    updated_by: str
    row_version: int


class CaseSummary(BaseModel):
    case_id: str
    title: str
    state: State
    current_manifest_sha256: str | None
    current_case_version: int | None
    updated_at: datetime
    row_version: int


class CasePage(BaseModel):
    items: list[CaseSummary]
    next_cursor: str | None


class TransitionOut(BaseModel):
    action: str
    from_state: str | None
    to_state: str
    actor_id: str
    at: datetime
    manifest_sha256: str | None
    reason: str | None


class TransitionPage(BaseModel):
    items: list[TransitionOut]
    next_cursor: str | None


class QcReviewPage(BaseModel):
    items: list[QcReviewOut]
    next_cursor: str | None


class ApprovalPage(BaseModel):
    items: list[ApprovalOut]
    next_cursor: str | None
