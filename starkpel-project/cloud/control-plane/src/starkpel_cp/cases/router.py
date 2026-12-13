"""HTTP routes of the cases module (thin: parsing, service call, response, commit)."""

from __future__ import annotations

from fastapi import APIRouter, Depends, Query, Request
from fastapi.responses import JSONResponse

from ..api.http import (
    UnitOfWork,
    get_uow,
    idempotency_for,
    json_body,
    json_request_doc,
    model_response,
    problem_responses,
    require_if_match,
    tenant_context,
)
from ..api.pagination import PageParams, decode_cursor, encode_cursor, page_params
from ..context import TenantContext
from ..retention import service as retention
from ..retention.schemas import DeletionOut, DeletionReason
from . import service
from .models import CaseTransition, ClinicalApproval, QcReview
from .schemas import (
    ApprovalCreate,
    ApprovalOut,
    ApprovalPage,
    CaseCreate,
    CaseOut,
    CasePage,
    CaseUpdate,
    QcReviewCreate,
    QcReviewOut,
    QcReviewPage,
    SourceRegistration,
    State,
    TransitionOut,
    TransitionPage,
    WithdrawRequest,
)

router = APIRouter(prefix="/api/v1/cases", tags=["cases"])
WRITE_ERRORS = problem_responses(400, 404, 409, 412, 413, 415, 422, 428)


def _case_response(ctx: TenantContext, case_id: str, status_code: int = 200) -> JSONResponse:
    case = service.get_case(ctx.repo, case_id)
    return model_response(service.case_out(ctx.repo, case), status_code, row_version=case.row_version,
                          location=f"/api/v1/cases/{case.case_id}" if status_code == 201 else None)


@router.post("", status_code=201, response_model=CaseOut, openapi_extra=json_request_doc(CaseCreate),
             responses=problem_responses(400, 409, 413, 415, 422))
def create_case(request: Request, ctx: TenantContext = Depends(tenant_context), uow: UnitOfWork = Depends(get_uow),
                body: CaseCreate = Depends(json_body(CaseCreate))) -> JSONResponse:
    idem = idempotency_for(request, ctx, "case.create")
    if (replayed := idem.replay()) is not None:
        return replayed
    case = service.create_case(ctx, body)
    response = _case_response(ctx, case.case_id, 201)
    idem.remember(response, ctx.now())
    uow.commit()
    return response


@router.get("", response_model=CasePage, responses=problem_responses(400))
def list_cases(ctx: TenantContext = Depends(tenant_context), uow: UnitOfWork = Depends(get_uow),
               page: PageParams = Depends(page_params),
               state: State | None = Query(default=None, description="Only cases in this state.")) -> CasePage:
    cases, after = service.page_cases(ctx.repo, state, decode_cursor("case", page.cursor), page.limit)
    ctx.audit("case.list", "case", None)
    uow.commit()
    return CasePage(items=[service.case_summary(c) for c in cases], next_cursor=encode_cursor("case", after))


@router.get("/{case_id}", response_model=CaseOut, responses=problem_responses(404))
def get_case(case_id: str, ctx: TenantContext = Depends(tenant_context),
             uow: UnitOfWork = Depends(get_uow)) -> JSONResponse:
    response = _case_response(ctx, case_id)
    ctx.audit("case.read", "case", case_id)
    uow.commit()
    return response


@router.patch("/{case_id}", response_model=CaseOut, openapi_extra=json_request_doc(CaseUpdate),
              responses=WRITE_ERRORS)
def update_case(case_id: str, request: Request, ctx: TenantContext = Depends(tenant_context),
                uow: UnitOfWork = Depends(get_uow), body: CaseUpdate = Depends(json_body(CaseUpdate))) -> JSONResponse:
    case = service.get_case(ctx.repo, case_id)
    require_if_match(request, case.row_version)
    service.update_case(ctx, case, body)
    response = _case_response(ctx, case_id)
    uow.commit()
    return response


@router.delete("/{case_id}", response_model=DeletionOut, responses=problem_responses(404, 409, 412, 428))
def delete_case(case_id: str, request: Request, ctx: TenantContext = Depends(tenant_context),
                uow: UnitOfWork = Depends(get_uow),
                reason: DeletionReason = Query(description="Why the case is deleted (recorded and audited).")
                ) -> DeletionOut:
    case = service.get_case(ctx.repo, case_id)
    require_if_match(request, case.row_version)
    record = retention.delete_case(ctx, case, reason)  # commits the logical deletion, then removes the objects
    return DeletionOut.of(record)


@router.post("/{case_id}/source", response_model=CaseOut, openapi_extra=json_request_doc(SourceRegistration),
             responses=WRITE_ERRORS)
def register_source(case_id: str, request: Request, ctx: TenantContext = Depends(tenant_context),
                    uow: UnitOfWork = Depends(get_uow),
                    body: SourceRegistration = Depends(json_body(SourceRegistration))) -> JSONResponse:
    case = service.get_case(ctx.repo, case_id)
    require_if_match(request, case.row_version)
    service.register_source(ctx, case, body)
    response = _case_response(ctx, case_id)
    uow.commit()
    return response


@router.get("/{case_id}/transitions", response_model=TransitionPage, responses=problem_responses(400, 404))
def list_transitions(case_id: str, ctx: TenantContext = Depends(tenant_context), uow: UnitOfWork = Depends(get_uow),
                     page: PageParams = Depends(page_params)) -> TransitionPage:
    service.get_case(ctx.repo, case_id)
    rows, after = ctx.repo.page(CaseTransition, CaseTransition.case_id == case_id,
                                after=decode_cursor("transition", page.cursor), limit=page.limit,
                                id_column=CaseTransition.id)
    ctx.audit("case.read_transitions", "case", case_id)
    uow.commit()
    items = [TransitionOut(action=t.action, from_state=t.from_state, to_state=t.to_state, actor_id=t.actor_id,
                           at=t.at, manifest_sha256=t.manifest_sha256, reason=t.reason) for t in rows]
    return TransitionPage(items=items, next_cursor=encode_cursor("transition", after))


@router.post("/{case_id}/qc-reviews", status_code=201, response_model=QcReviewOut,
             openapi_extra=json_request_doc(QcReviewCreate), responses=WRITE_ERRORS)
def create_qc_review(case_id: str, request: Request, ctx: TenantContext = Depends(tenant_context),
                     uow: UnitOfWork = Depends(get_uow),
                     body: QcReviewCreate = Depends(json_body(QcReviewCreate))) -> JSONResponse:
    idem = idempotency_for(request, ctx, "case.qc_review")
    if (replayed := idem.replay()) is not None:
        return replayed
    case = service.get_case(ctx.repo, case_id)
    require_if_match(request, case.row_version)
    review = service.record_qc_review(ctx, case, body)
    response = model_response(service.qc_out(review), 201, row_version=case.row_version)
    idem.remember(response, ctx.now())
    uow.commit()
    return response


@router.get("/{case_id}/qc-reviews", response_model=QcReviewPage, responses=problem_responses(400, 404))
def list_qc_reviews(case_id: str, ctx: TenantContext = Depends(tenant_context), uow: UnitOfWork = Depends(get_uow),
                    page: PageParams = Depends(page_params)) -> QcReviewPage:
    service.get_case(ctx.repo, case_id)
    rows, after = ctx.repo.page(QcReview, QcReview.case_id == case_id, after=decode_cursor("qc", page.cursor),
                                limit=page.limit, id_column=QcReview.id)
    ctx.audit("case.read_qc_reviews", "case", case_id)
    uow.commit()
    return QcReviewPage(items=[service.qc_out(r) for r in rows], next_cursor=encode_cursor("qc", after))


@router.post("/{case_id}/approvals", status_code=201, response_model=ApprovalOut,
             openapi_extra=json_request_doc(ApprovalCreate), responses=WRITE_ERRORS)
def create_approval(case_id: str, request: Request, ctx: TenantContext = Depends(tenant_context),
                    uow: UnitOfWork = Depends(get_uow),
                    body: ApprovalCreate = Depends(json_body(ApprovalCreate))) -> JSONResponse:
    idem = idempotency_for(request, ctx, "case.approval")
    if (replayed := idem.replay()) is not None:
        return replayed
    case = service.get_case(ctx.repo, case_id)
    require_if_match(request, case.row_version)
    approval = service.record_approval(ctx, case, body)
    response = model_response(service.approval_out(approval), 201, row_version=case.row_version)
    idem.remember(response, ctx.now())
    uow.commit()
    return response


@router.get("/{case_id}/approvals", response_model=ApprovalPage, responses=problem_responses(400, 404))
def list_approvals(case_id: str, ctx: TenantContext = Depends(tenant_context), uow: UnitOfWork = Depends(get_uow),
                   page: PageParams = Depends(page_params)) -> ApprovalPage:
    service.get_case(ctx.repo, case_id)
    rows, after = ctx.repo.page(ClinicalApproval, ClinicalApproval.case_id == case_id,
                                after=decode_cursor("approval", page.cursor), limit=page.limit,
                                id_column=ClinicalApproval.id)
    ctx.audit("case.read_approvals", "case", case_id)
    uow.commit()
    return ApprovalPage(items=[service.approval_out(a) for a in rows], next_cursor=encode_cursor("approval", after))


@router.post("/{case_id}/withdraw", response_model=CaseOut, openapi_extra=json_request_doc(WithdrawRequest),
             responses=WRITE_ERRORS)
def withdraw_case(case_id: str, request: Request, ctx: TenantContext = Depends(tenant_context),
                  uow: UnitOfWork = Depends(get_uow),
                  body: WithdrawRequest = Depends(json_body(WithdrawRequest))) -> JSONResponse:
    case = service.get_case(ctx.repo, case_id)
    require_if_match(request, case.row_version)
    service.withdraw(ctx, case, body.reason)
    response = _case_response(ctx, case_id)
    uow.commit()
    return response


@router.post("/{case_id}/archive", response_model=CaseOut, responses=problem_responses(404, 409, 412, 428))
def archive_case(case_id: str, request: Request, ctx: TenantContext = Depends(tenant_context),
                 uow: UnitOfWork = Depends(get_uow)) -> JSONResponse:
    case = service.get_case(ctx.repo, case_id)
    require_if_match(request, case.row_version)
    service.archive(ctx, case)
    response = _case_response(ctx, case_id)
    uow.commit()
    return response
