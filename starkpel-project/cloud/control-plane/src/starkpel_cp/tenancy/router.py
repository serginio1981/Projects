"""HTTP routes of the tenant registry (platform) and of the caller's own tenant."""

from __future__ import annotations

from fastapi import APIRouter, Depends, Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel

from ..api.http import (
    UnitOfWork,
    get_uow,
    json_body,
    json_request_doc,
    model_response,
    platform_context,
    problem_responses,
    require_if_match,
    tenant_context,
)
from ..api.idempotency import Idempotency
from ..api.pagination import PageParams, decode_cursor, encode_cursor, page_params
from ..context import PlatformContext, TenantContext
from . import service
from .schemas import TenantCreate, TenantOut, TenantPolicyUpdate, TenantUpdate

platform_router = APIRouter(prefix="/api/v1/tenants", tags=["platform"])
tenant_router = APIRouter(prefix="/api/v1/tenant", tags=["tenant"])


class TenantPage(BaseModel):
    items: list[TenantOut]
    next_cursor: str | None


@platform_router.post("", status_code=201, response_model=TenantOut, openapi_extra=json_request_doc(TenantCreate),
                      responses=problem_responses(400, 409, 413, 415, 422))
def create_tenant(request: Request, pctx: PlatformContext = Depends(platform_context),
                  uow: UnitOfWork = Depends(get_uow),
                  body: TenantCreate = Depends(json_body(TenantCreate))) -> JSONResponse:
    idem = Idempotency(request, pctx.session, "tenant.create", f"platform/{pctx.principal.subject}")
    if (replayed := idem.replay()) is not None:
        return replayed
    tenant = service.create_tenant(pctx, body)
    response = model_response(TenantOut.of(tenant), 201, row_version=tenant.row_version,
                              location=f"/api/v1/tenants/{tenant.tenant_id}")
    idem.remember(response, pctx.now())
    uow.commit()
    return response


@platform_router.get("", response_model=TenantPage, responses=problem_responses(400))
def list_tenants(pctx: PlatformContext = Depends(platform_context),
                 page: PageParams = Depends(page_params)) -> TenantPage:
    tenants, after = service.list_tenants(pctx, decode_cursor("tenant", page.cursor), page.limit)
    return TenantPage(items=[TenantOut.of(t) for t in tenants], next_cursor=encode_cursor("tenant", after))


@platform_router.get("/{tenant_id}", response_model=TenantOut, responses=problem_responses(404))
def get_tenant(tenant_id: str, pctx: PlatformContext = Depends(platform_context)) -> JSONResponse:
    tenant = service.get_tenant(pctx, tenant_id)
    return model_response(TenantOut.of(tenant), row_version=tenant.row_version)


@platform_router.patch("/{tenant_id}", response_model=TenantOut, openapi_extra=json_request_doc(TenantUpdate),
                       responses=problem_responses(400, 404, 412, 413, 415, 422, 428))
def update_tenant(tenant_id: str, request: Request, pctx: PlatformContext = Depends(platform_context),
                  uow: UnitOfWork = Depends(get_uow),
                  body: TenantUpdate = Depends(json_body(TenantUpdate))) -> JSONResponse:
    tenant = service.get_tenant(pctx, tenant_id)
    require_if_match(request, tenant.row_version)
    service.update_tenant(pctx, tenant, body)
    response = model_response(TenantOut.of(tenant), row_version=tenant.row_version)
    uow.commit()
    return response


@tenant_router.get("", response_model=TenantOut)
def get_own_tenant(ctx: TenantContext = Depends(tenant_context)) -> JSONResponse:
    tenant = service.own_tenant(ctx)
    return model_response(TenantOut.of(tenant), row_version=tenant.row_version)


@tenant_router.patch("/policy", response_model=TenantOut, openapi_extra=json_request_doc(TenantPolicyUpdate),
                     responses=problem_responses(400, 412, 413, 415, 422, 428))
def update_policy(request: Request, ctx: TenantContext = Depends(tenant_context), uow: UnitOfWork = Depends(get_uow),
                  body: TenantPolicyUpdate = Depends(json_body(TenantPolicyUpdate))) -> JSONResponse:
    tenant = service.own_tenant(ctx)
    require_if_match(request, tenant.row_version)
    service.update_policy(ctx, tenant, body)
    response = model_response(TenantOut.of(tenant), row_version=tenant.row_version)
    uow.commit()
    return response
