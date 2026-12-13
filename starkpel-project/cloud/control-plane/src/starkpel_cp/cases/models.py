"""Case records. Every table is tenant-owned and reached only through the tenant repository."""

from __future__ import annotations

from datetime import datetime
from typing import Any

from sqlalchemy import JSON, Index, Integer, String, Text, UniqueConstraint
from sqlalchemy.orm import Mapped, mapped_column

from ..db import Base, PkType, UTCDateTime
from ..tenancy.scope import TenantOwned


class Case(TenantOwned, Base):
    """A case. ``current_manifest_sha256`` names the current bundle; the quality review and the
    approval that count are the ones recorded for that very bundle."""

    __tablename__ = "cases"
    __table_args__ = (UniqueConstraint("tenant_id", "case_id"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    case_id: Mapped[str] = mapped_column(String(36), nullable=False)
    title: Mapped[str] = mapped_column(String(200), nullable=False)
    state: Mapped[str] = mapped_column(String(24), nullable=False)
    source_kind: Mapped[str | None] = mapped_column(String(32), nullable=True)
    deid_attestation: Mapped[dict[str, Any] | None] = mapped_column(JSON, nullable=True)
    deid_attestation_id: Mapped[str | None] = mapped_column(String(36), nullable=True)
    current_manifest_sha256: Mapped[str | None] = mapped_column(String(64), nullable=True)
    current_case_version: Mapped[int | None] = mapped_column(Integer, nullable=True)
    created_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    created_by: Mapped[str] = mapped_column(String(128), nullable=False)
    updated_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    updated_by: Mapped[str] = mapped_column(String(128), nullable=False)
    deleted_at: Mapped[datetime | None] = mapped_column(UTCDateTime(), nullable=True)
    row_version: Mapped[int] = mapped_column(Integer, nullable=False)

    __mapper_args__ = {"version_id_col": row_version}


class CaseTransition(TenantOwned, Base):
    """Every change of state (and every new bundle), in order."""

    __tablename__ = "case_transitions"
    __table_args__ = (Index("ix_case_transitions_case", "tenant_id", "case_id"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    case_id: Mapped[str] = mapped_column(String(36), nullable=False)
    action: Mapped[str] = mapped_column(String(32), nullable=False)
    from_state: Mapped[str | None] = mapped_column(String(24), nullable=True)
    to_state: Mapped[str] = mapped_column(String(24), nullable=False)
    actor_id: Mapped[str] = mapped_column(String(128), nullable=False)
    at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    manifest_sha256: Mapped[str | None] = mapped_column(String(64), nullable=True)
    reason: Mapped[str | None] = mapped_column(Text, nullable=True)


class QcReview(TenantOwned, Base):
    """Quality review of one exact bundle (``manifest_sha256``)."""

    __tablename__ = "qc_reviews"
    __table_args__ = (Index("ix_qc_reviews_case", "tenant_id", "case_id"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    case_id: Mapped[str] = mapped_column(String(36), nullable=False)
    manifest_sha256: Mapped[str] = mapped_column(String(64), nullable=False)
    reviewer_id: Mapped[str] = mapped_column(String(128), nullable=False)
    outcome: Mapped[str] = mapped_column(String(8), nullable=False)
    comment: Mapped[str | None] = mapped_column(Text, nullable=True)
    at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)


class ClinicalApproval(TenantOwned, Base):
    """Decision of a surgeon on one exact bundle, with the scope of the approval."""

    __tablename__ = "clinical_approvals"
    __table_args__ = (Index("ix_clinical_approvals_case", "tenant_id", "case_id"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    case_id: Mapped[str] = mapped_column(String(36), nullable=False)
    manifest_sha256: Mapped[str] = mapped_column(String(64), nullable=False)
    case_version: Mapped[int] = mapped_column(Integer, nullable=False)
    approver_id: Mapped[str] = mapped_column(String(128), nullable=False)
    decision: Mapped[str] = mapped_column(String(10), nullable=False)
    scope_note: Mapped[str | None] = mapped_column(Text, nullable=True)
    comment: Mapped[str | None] = mapped_column(Text, nullable=True)
    at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
