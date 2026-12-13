"""HTTP routes of the device shadow and of case publication to devices."""

from __future__ import annotations

from fastapi import APIRouter, Depends, Request
from fastapi.responses import JSONResponse, Response

from ..api.http import (
    UnitOfWork,
    get_uow,
    json_body,
    json_request_doc,
    model_response,
    problem_responses,
    require_if_match,
    tenant_context,
)
from ..context import TenantContext
from ..devices.service import get_device
from ..errors import conflict
from ..shadow.models import CaseAssignment, DeviceShadow
from . import service
from .schemas import AssignmentOut, CaseAssignmentCreate, DesiredSettingsUpdate, ShadowOut

router = APIRouter(prefix="/api/v1/devices/{device_id}", tags=["shadow"])


def _shadow_out(shadow: DeviceShadow) -> ShadowOut:
    return ShadowOut(device_id=shadow.device_id, desired=shadow.desired_doc, desired_version=shadow.desired_version,
                     desired_updated_at=shadow.desired_updated_at, reported=shadow.reported_doc,
                     reported_at=shadow.reported_at, pending=service.pending_differences(shadow),
                     row_version=shadow.row_version)


def _assignment_out(a: CaseAssignment) -> AssignmentOut:
    return AssignmentOut(device_id=a.device_id, case_id=a.case_id, case_version=a.case_version,
                         manifest_sha256=a.manifest_sha256, active=a.active, assigned_at=a.assigned_at,
                         assigned_by=a.assigned_by, ended_at=a.ended_at, end_reason=a.end_reason)


@router.get("/shadow", response_model=ShadowOut, responses=problem_responses(404))
def get_shadow(device_id: str, ctx: TenantContext = Depends(tenant_context)) -> JSONResponse:
    get_device(ctx.repo, device_id)
    shadow = service.get_shadow(ctx.repo, device_id)
    return model_response(_shadow_out(shadow), row_version=shadow.row_version)


@router.patch("/shadow/desired", response_model=ShadowOut, openapi_extra=json_request_doc(DesiredSettingsUpdate),
              responses=problem_responses(400, 404, 409, 412, 415, 422, 428))
def update_desired(device_id: str, request: Request, ctx: TenantContext = Depends(tenant_context),
                   uow: UnitOfWork = Depends(get_uow),
                   body: DesiredSettingsUpdate = Depends(json_body(DesiredSettingsUpdate))) -> JSONResponse:
    device = get_device(ctx.repo, device_id)
    shadow = service.get_shadow(ctx.repo, device_id)
    require_if_match(request, shadow.row_version)
    if device.status == "revoked":
        raise conflict("device_revoked", "the device is revoked")
    service.update_settings(ctx, shadow, {name: getattr(body, name) for name in body.model_fields_set})
    ctx.session.flush()
    response = model_response(_shadow_out(shadow), row_version=shadow.row_version)
    uow.commit()
    return response


@router.get("/cases", response_model=list[AssignmentOut], responses=problem_responses(404))
def list_assignments(device_id: str, ctx: TenantContext = Depends(tenant_context)) -> list[AssignmentOut]:
    get_device(ctx.repo, device_id)
    rows = ctx.repo.all(CaseAssignment, CaseAssignment.device_id == device_id, CaseAssignment.active.is_(True),
                        order_by=CaseAssignment.id)
    return [_assignment_out(a) for a in rows]


@router.post("/cases", status_code=201, response_model=AssignmentOut,
             openapi_extra={**json_request_doc(CaseAssignmentCreate), "x-starkpel-idempotency": False},
             responses=problem_responses(400, 404, 409, 415, 422))
def assign_case(device_id: str, ctx: TenantContext = Depends(tenant_context), uow: UnitOfWork = Depends(get_uow),
                body: CaseAssignmentCreate = Depends(json_body(CaseAssignmentCreate))) -> JSONResponse:
    """Publish a case to a device: a ``clinically_approved`` case becomes ``published``; only the
    clinically approved bundle is assigned. Idempotent (200 when already assigned)."""
    device = get_device(ctx.repo, device_id)
    assignment, created = service.assign_case(ctx, device, body.case_id)
    response = model_response(_assignment_out(assignment), 201 if created else 200)
    uow.commit()
    return response


@router.delete("/cases/{case_id}", status_code=204, responses=problem_responses(404))
def unassign_case(device_id: str, case_id: str, ctx: TenantContext = Depends(tenant_context),
                  uow: UnitOfWork = Depends(get_uow)) -> Response:
    device = get_device(ctx.repo, device_id)
    service.unassign_case(ctx, device, case_id)
    uow.commit()
    return Response(status_code=204)
