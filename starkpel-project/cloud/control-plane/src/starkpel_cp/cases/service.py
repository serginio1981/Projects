"""Rules of the case life cycle. Every function takes a :class:`TenantContext`; all reads and
writes go through its tenant repository, so a case of another tenant is simply not found."""

from __future__ import annotations

import uuid
from collections.abc import Sequence

from ..bundles.models import Bundle
from ..context import TenantContext
from ..errors import ApiProblem, conflict, not_found, unprocessable
from ..retention.models import DeletionRecord
from ..tenancy.repository import TenantRepository
from . import state as sm
from .models import Case, CaseTransition, ClinicalApproval, QcReview
from .schemas import (
    ApprovalCreate,
    ApprovalOut,
    CaseCreate,
    CaseOut,
    CaseSummary,
    CaseUpdate,
    CurrentBundleOut,
    QcReviewCreate,
    QcReviewOut,
    SourceRegistration,
)


def get_case(repo: TenantRepository, case_id: str) -> Case:
    case = repo.one_or_none(Case, Case.case_id == case_id, Case.deleted_at.is_(None))
    if case is None:
        raise not_found("case")
    return case


def create_case(ctx: TenantContext, data: CaseCreate) -> Case:
    case_id = data.case_id or str(uuid.uuid4())
    if ctx.repo.one_or_none(Case, Case.case_id == case_id) is not None or ctx.repo.one_or_none(
        DeletionRecord, DeletionRecord.resource_type == "case", DeletionRecord.resource_id == case_id
    ) is not None:
        raise conflict("case_id_exists", "this case_id is or was in use in the tenant")
    now, who = ctx.now(), ctx.principal.subject
    case = Case(case_id=case_id, title=data.title, state=sm.DRAFT, created_at=now, created_by=who, updated_at=now,
                updated_by=who)
    ctx.repo.add(case)
    _record(ctx, case, "create", None)
    ctx.audit("case.create", "case", case_id)
    return case


def _record(ctx: TenantContext, case: Case, action: str, from_state: str | None, *,
            manifest_sha256: str | None = None, reason: str | None = None) -> None:
    ctx.repo.add(CaseTransition(case_id=case.case_id, action=action, from_state=from_state, to_state=case.state,
                                actor_id=ctx.principal.subject, at=ctx.now(), manifest_sha256=manifest_sha256,
                                reason=reason))
    case.updated_at = ctx.now()
    case.updated_by = ctx.principal.subject
    ctx.session.flush()


def _apply(ctx: TenantContext, case: Case, action: str, *, manifest_sha256: str | None = None,
           reason: str | None = None) -> None:
    transition = sm.check(action, case.state)
    previous = case.state
    if transition.target is not None:
        case.state = transition.target
    _record(ctx, case, action, previous, manifest_sha256=manifest_sha256, reason=reason)


def update_case(ctx: TenantContext, case: Case, data: CaseUpdate) -> Case:
    sm.check("update", case.state)
    case.title = data.title
    case.updated_at = ctx.now()
    case.updated_by = ctx.principal.subject
    ctx.session.flush()
    ctx.audit("case.update", "case", case.case_id)
    return case


def register_source(ctx: TenantContext, case: Case, data: SourceRegistration) -> Case:
    sm.check("register_source", case.state)
    attestation = data.deid_attestation
    if data.kind == "synthetic_phantom":
        if attestation is not None:
            raise unprocessable("attestation_not_allowed", "a synthetic case carries no de-identification attestation")
    else:
        if attestation is None:
            raise unprocessable("deid_attestation_missing", "a de-identified study needs its attestation")
        issue = ctx.container.schemas.first_issue("deid-attestation", attestation)
        if issue is not None:
            raise unprocessable("attestation_invalid", issue.describe(), pointer=issue.pointer)
    case.source_kind = data.kind
    case.deid_attestation = attestation
    case.deid_attestation_id = attestation["attestation_id"] if attestation is not None else None
    _apply(ctx, case, "register_source")
    ctx.audit("case.register_source", "case", case.case_id)
    return case


def current_bundle(repo: TenantRepository, case: Case) -> Bundle | None:
    if case.current_manifest_sha256 is None:
        return None
    return repo.one_or_none(Bundle, Bundle.manifest_sha256 == case.current_manifest_sha256)


def _require_current(case: Case, manifest_sha256: str) -> None:
    if case.current_manifest_sha256 != manifest_sha256:
        raise conflict("stale_bundle", "manifest_sha256 is not the current bundle of the case",
                       current_manifest_sha256=case.current_manifest_sha256)


def record_qc_review(ctx: TenantContext, case: Case, data: QcReviewCreate) -> QcReview:
    action = "qc_pass" if data.outcome == "pass" else "qc_reject"
    sm.check(action, case.state)
    _require_current(case, data.manifest_sha256)
    bundle = current_bundle(ctx.repo, case)
    if data.outcome == "pass" and bundle is not None and bundle.uploaded_by == ctx.principal.subject:
        # Four eyes: whoever produced the current bundle cannot pass its quality review.
        raise ApiProblem(403, "four_eyes_required", "Forbidden",
                         "the quality review must be done by someone other than the uploader of the bundle")
    review = QcReview(case_id=case.case_id, manifest_sha256=data.manifest_sha256, reviewer_id=ctx.principal.subject,
                      outcome=data.outcome, comment=data.comment, at=ctx.now())
    ctx.repo.add(review)
    _apply(ctx, case, action, manifest_sha256=data.manifest_sha256)
    ctx.audit("case." + action, "case", case.case_id)
    return review


def record_approval(ctx: TenantContext, case: Case, data: ApprovalCreate) -> ClinicalApproval:
    action = "approve" if data.decision == "approved" else "reject_approval"
    sm.check(action, case.state)
    _require_current(case, data.manifest_sha256)
    assert case.current_case_version is not None  # a case past modeled has a current bundle
    approval = ClinicalApproval(case_id=case.case_id, manifest_sha256=data.manifest_sha256,
                                case_version=case.current_case_version, approver_id=ctx.principal.subject,
                                decision=data.decision, scope_note=data.scope_note, comment=data.comment,
                                at=ctx.now())
    ctx.repo.add(approval)
    _apply(ctx, case, action, manifest_sha256=data.manifest_sha256)
    ctx.audit("case." + action, "case", case.case_id)
    return approval


def apply_new_bundle(ctx: TenantContext, case: Case, bundle: Bundle) -> None:
    """The verified ``bundle`` becomes the current one: the case returns to ``modeled`` and earlier
    reviews and approvals stop counting (they name another ``manifest_sha256``)."""
    sm.check("upload_bundle", case.state)
    case.current_manifest_sha256 = bundle.manifest_sha256
    case.current_case_version = bundle.case_version
    _apply(ctx, case, "upload_bundle", manifest_sha256=bundle.manifest_sha256)
    for hook in ctx.container.hooks.on_bundle_registered:
        hook(ctx, case, bundle)


def current_approval(repo: TenantRepository, case: Case) -> ClinicalApproval | None:
    """The approval that holds now: of the current bundle, while approved or published."""
    if case.state not in {sm.CLINICALLY_APPROVED, sm.PUBLISHED} or case.current_manifest_sha256 is None:
        return None
    found = repo.all(ClinicalApproval, ClinicalApproval.case_id == case.case_id,
                     ClinicalApproval.manifest_sha256 == case.current_manifest_sha256,
                     ClinicalApproval.decision == "approved", order_by=ClinicalApproval.id.desc())
    return found[0] if found else None


def current_qc_review(repo: TenantRepository, case: Case) -> QcReview | None:
    if case.current_manifest_sha256 is None or case.state in {sm.MODELED, sm.WITHDRAWN, sm.ARCHIVED}:
        return None
    found = repo.all(QcReview, QcReview.case_id == case.case_id, QcReview.outcome == "pass",
                     QcReview.manifest_sha256 == case.current_manifest_sha256, order_by=QcReview.id.desc())
    return found[0] if found else None


def mark_published(ctx: TenantContext, case: Case) -> None:
    """``clinically_approved -> published``: for part B, when the case is first assigned to a table."""
    sm.check("publish", case.state)
    if current_approval(ctx.repo, case) is None:
        raise conflict("approval_missing", "the current bundle has no clinical approval")
    _apply(ctx, case, "publish", manifest_sha256=case.current_manifest_sha256)
    ctx.audit("case.publish", "case", case.case_id)


def withdraw(ctx: TenantContext, case: Case, reason: str) -> None:
    _apply(ctx, case, "withdraw", manifest_sha256=case.current_manifest_sha256, reason=reason)
    for hook in ctx.container.hooks.on_case_withdrawn:
        hook(ctx, case)
    ctx.audit("case.withdraw", "case", case.case_id)


def archive(ctx: TenantContext, case: Case) -> None:
    _apply(ctx, case, "archive", manifest_sha256=case.current_manifest_sha256)
    for hook in ctx.container.hooks.on_case_archived:
        hook(ctx, case)
    ctx.audit("case.archive", "case", case.case_id)


def page_cases(repo: TenantRepository, state: str | None, after: int | None,
               limit: int) -> tuple[Sequence[Case], int | None]:
    criteria = [Case.deleted_at.is_(None)]
    if state is not None:
        criteria.append(Case.state == state)
    return repo.page(Case, *criteria, after=after, limit=limit, id_column=Case.id)


def qc_out(review: QcReview) -> QcReviewOut:
    return QcReviewOut(manifest_sha256=review.manifest_sha256, reviewer_id=review.reviewer_id,
                       outcome=review.outcome, comment=review.comment, at=review.at)  # type: ignore[arg-type]


def approval_out(approval: ClinicalApproval) -> ApprovalOut:
    return ApprovalOut(manifest_sha256=approval.manifest_sha256, case_version=approval.case_version,
                       approver_id=approval.approver_id, decision=approval.decision,  # type: ignore[arg-type]
                       scope_note=approval.scope_note, comment=approval.comment, at=approval.at)


def case_summary(case: Case) -> CaseSummary:
    return CaseSummary(case_id=case.case_id, title=case.title, state=case.state,  # type: ignore[arg-type]
                       current_manifest_sha256=case.current_manifest_sha256,
                       current_case_version=case.current_case_version, updated_at=case.updated_at,
                       row_version=case.row_version)


def case_out(repo: TenantRepository, case: Case) -> CaseOut:
    bundle = current_bundle(repo, case)
    review = current_qc_review(repo, case)
    approval = current_approval(repo, case)
    return CaseOut(
        case_id=case.case_id, title=case.title, state=case.state,  # type: ignore[arg-type]
        source_kind=case.source_kind, deid_attestation_id=case.deid_attestation_id,  # type: ignore[arg-type]
        current_bundle=None if bundle is None else CurrentBundleOut(
            manifest_sha256=bundle.manifest_sha256, case_version=bundle.case_version,
            uploaded_by=bundle.uploaded_by, uploaded_at=bundle.uploaded_at),
        current_qc_review=None if review is None else qc_out(review),
        current_approval=None if approval is None else approval_out(approval),
        allowed_actions=sm.allowed_actions(case.state),
        created_at=case.created_at, created_by=case.created_by, updated_at=case.updated_at,
        updated_by=case.updated_by, row_version=case.row_version,
    )
