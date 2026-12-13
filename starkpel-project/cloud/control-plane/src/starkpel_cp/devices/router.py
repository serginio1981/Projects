"""HTTP routes of the device registry (tenant), of enrollment and of the device token exchange
(public: authenticated by the enrollment token or by the proof-of-possession assertion)."""

from __future__ import annotations

from fastapi import APIRouter, Depends, Request
from fastapi.responses import JSONResponse

from ..api.http import (
    UnitOfWork,
    get_container,
    get_uow,
    idempotency_for,
    json_body,
    json_request_doc,
    model_response,
    problem_responses,
    request_id,
    require_if_match,
    tenant_context,
)
from ..api.pagination import PageParams, decode_cursor, encode_cursor, page_params
from ..context import TenantContext
from . import service
from .schemas import (
    DeviceCreate,
    DeviceOut,
    DevicePage,
    DeviceRevoke,
    EnrollmentTokenCreate,
    EnrollmentTokenOut,
    EnrollRequest,
    EnrollResponse,
    TokenRequest,
    TokenResponse,
)

router = APIRouter(prefix="/api/v1/devices", tags=["devices"])
device_api = APIRouter(prefix="/api/v1/device", tags=["device-api"])


@router.post("", status_code=201, response_model=DeviceOut, openapi_extra=json_request_doc(DeviceCreate),
             responses=problem_responses(400, 409, 413, 415, 422))
def register_device(request: Request, ctx: TenantContext = Depends(tenant_context), uow: UnitOfWork = Depends(get_uow),
                    body: DeviceCreate = Depends(json_body(DeviceCreate))) -> JSONResponse:
    idem = idempotency_for(request, ctx, "device.register")
    if (replayed := idem.replay()) is not None:
        return replayed
    device = service.register(ctx, body)
    response = model_response(service.device_out(ctx.repo, device), 201, row_version=device.row_version,
                              location=f"/api/v1/devices/{device.device_id}")
    idem.remember(response, ctx.now())
    uow.commit()
    return response


@router.get("", response_model=DevicePage, responses=problem_responses(400))
def list_devices(ctx: TenantContext = Depends(tenant_context), page: PageParams = Depends(page_params)) -> DevicePage:
    devices, after = service.page(ctx.repo, decode_cursor("device", page.cursor), page.limit)
    return DevicePage(items=[service.device_out(ctx.repo, d) for d in devices],
                      next_cursor=encode_cursor("device", after))


@router.get("/{device_id}", response_model=DeviceOut, responses=problem_responses(404))
def get_device(device_id: str, ctx: TenantContext = Depends(tenant_context)) -> JSONResponse:
    device = service.get_device(ctx.repo, device_id)
    return model_response(service.device_out(ctx.repo, device), row_version=device.row_version)


@router.post("/{device_id}/enrollment-tokens", status_code=201, response_model=EnrollmentTokenOut,
             openapi_extra={**json_request_doc(EnrollmentTokenCreate), "x-starkpel-idempotency": False},
             responses=problem_responses(400, 404, 409, 415, 422))
def create_enrollment_token(device_id: str, ctx: TenantContext = Depends(tenant_context),
                            uow: UnitOfWork = Depends(get_uow),
                            body: EnrollmentTokenCreate = Depends(json_body(EnrollmentTokenCreate))) -> JSONResponse:
    device = service.get_device(ctx.repo, device_id)
    token, row = service.create_enrollment_token(ctx, device, body.ttl_s)
    response = model_response(EnrollmentTokenOut(token=token, token_id=row.token_id, device_id=device.device_id,
                                                  expires_at=row.expires_at), 201)
    response.headers["Cache-Control"] = "no-store"
    uow.commit()
    return response


@router.post("/{device_id}/revoke", response_model=DeviceOut, openapi_extra=json_request_doc(DeviceRevoke),
             responses=problem_responses(400, 404, 409, 412, 415, 422, 428))
def revoke_device(device_id: str, request: Request, ctx: TenantContext = Depends(tenant_context),
                  uow: UnitOfWork = Depends(get_uow),
                  body: DeviceRevoke = Depends(json_body(DeviceRevoke))) -> JSONResponse:
    device = service.get_device(ctx.repo, device_id)
    require_if_match(request, device.row_version)
    service.revoke(ctx, device, body.reason)
    response = model_response(service.device_out(ctx.repo, device), row_version=device.row_version)
    uow.commit()
    return response


@device_api.post("/enroll", response_model=EnrollResponse, openapi_extra=json_request_doc(EnrollRequest),
                 responses=problem_responses(400, 413, 415, 422, 503))
def enroll(request: Request, uow: UnitOfWork = Depends(get_uow),
           body: EnrollRequest = Depends(json_body(EnrollRequest))) -> JSONResponse:
    """Exchange a one-time enrollment token and a PKCS#10 CSR for a client certificate signed by the
    tenant's device CA (no bearer token: the enrollment token authenticates the call)."""
    outcome = service.enroll(uow.session, get_container(request), body.enrollment_token, body.csr_pem,
                             request_id(request))
    response = model_response(outcome.response)
    response.headers["Cache-Control"] = "no-store"
    uow.commit()
    return response


@device_api.post("/token", response_model=TokenResponse, openapi_extra=json_request_doc(TokenRequest),
                 responses=problem_responses(400, 413, 415, 422, 503))
def device_token(request: Request, uow: UnitOfWork = Depends(get_uow),
                 body: TokenRequest = Depends(json_body(TokenRequest))) -> JSONResponse:
    """Exchange a JWT assertion signed with the device certificate's key (proof of possession) for
    a short-lived device access token."""
    token, ttl = service.exchange_assertion(uow.session, get_container(request), body.assertion, request_id(request))
    response = model_response(TokenResponse(access_token=token, expires_in=ttl))
    response.headers["Cache-Control"] = "no-store"
    uow.commit()
    return response
