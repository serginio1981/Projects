"""HTTP routes of the signing-key trust store (thin: parsing, service call, response, commit)."""

from __future__ import annotations

from fastapi import APIRouter, Depends, Request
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
from . import service
from .schemas import SigningKeyCreate, SigningKeyOut, SigningKeyPage, SigningKeyRevoke

router = APIRouter(prefix="/api/v1/signing-keys", tags=["signing-keys"])


@router.get("", response_model=SigningKeyPage, responses=problem_responses(400))
def list_signing_keys(ctx: TenantContext = Depends(tenant_context),
                      page: PageParams = Depends(page_params)) -> SigningKeyPage:
    keys, after = service.page(ctx.repo, decode_cursor("signing_key", page.cursor), page.limit)
    return SigningKeyPage(items=[SigningKeyOut.of(k) for k in keys], next_cursor=encode_cursor("signing_key", after))


@router.post("", status_code=201, response_model=SigningKeyOut, openapi_extra=json_request_doc(SigningKeyCreate),
             responses=problem_responses(400, 409, 413, 415, 422))
def register_signing_key(request: Request, ctx: TenantContext = Depends(tenant_context),
                         uow: UnitOfWork = Depends(get_uow),
                         body: SigningKeyCreate = Depends(json_body(SigningKeyCreate))) -> JSONResponse:
    idem = idempotency_for(request, ctx, "signing_key.register")
    if (replayed := idem.replay()) is not None:
        return replayed
    key = service.register(ctx, body)
    response = model_response(SigningKeyOut.of(key), 201, row_version=key.row_version,
                              location=f"/api/v1/signing-keys/{key.key_id}")
    idem.remember(response, ctx.now())
    uow.commit()
    return response


@router.get("/{key_id}", response_model=SigningKeyOut, responses=problem_responses(404))
def get_signing_key(key_id: str, ctx: TenantContext = Depends(tenant_context)) -> JSONResponse:
    key = service.get(ctx.repo, key_id)
    return model_response(SigningKeyOut.of(key), row_version=key.row_version)


@router.post("/{key_id}/revoke", response_model=SigningKeyOut, openapi_extra=json_request_doc(SigningKeyRevoke),
             responses=problem_responses(400, 404, 409, 412, 415, 422, 428))
def revoke_signing_key(key_id: str, request: Request, ctx: TenantContext = Depends(tenant_context),
                       uow: UnitOfWork = Depends(get_uow),
                       body: SigningKeyRevoke = Depends(json_body(SigningKeyRevoke))) -> JSONResponse:
    key = service.get(ctx.repo, key_id)
    require_if_match(request, key.row_version)
    service.revoke(ctx, key, body.reason)
    response = model_response(SigningKeyOut.of(key), row_version=key.row_version)
    uow.commit()
    return response
