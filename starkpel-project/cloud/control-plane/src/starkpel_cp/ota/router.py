"""HTTP routes of OTA releases: registered by the platform, read by tenant administrators."""

from __future__ import annotations

from typing import Annotated, Literal

from fastapi import APIRouter, Depends, Query, Request
from fastapi.responses import JSONResponse

from ..api.http import (
    UnitOfWork,
    get_uow,
    json_body,
    json_request_doc,
    model_response,
    platform_context,
    problem_responses,
    tenant_context,
)
from ..api.idempotency import Idempotency
from ..api.pagination import PageParams, decode_cursor, encode_cursor, page_params
from ..context import PlatformContext, TenantContext
from . import service
from .schemas import OtaReleaseCreate, OtaReleaseOut, OtaReleasePage

router = APIRouter(prefix="/api/v1/ota-releases", tags=["ota"])


@router.post("", status_code=201, response_model=OtaReleaseOut, openapi_extra=json_request_doc(OtaReleaseCreate),
             responses=problem_responses(400, 409, 413, 415, 422, 503))
def register_release(request: Request, pctx: PlatformContext = Depends(platform_context),
                     uow: UnitOfWork = Depends(get_uow),
                     body: OtaReleaseCreate = Depends(json_body(OtaReleaseCreate))) -> JSONResponse:
    idem = Idempotency(request, pctx.session, "ota.register", f"platform/{pctx.principal.subject}")
    if (replayed := idem.replay()) is not None:
        return replayed
    row = service.register(pctx, body)
    response = model_response(service.release_out(row), 201, location=f"/api/v1/ota-releases/{row.release_id}")
    idem.remember(response, pctx.now())
    uow.commit()
    return response


@router.get("", response_model=OtaReleasePage, responses=problem_responses(400))
def list_releases(ctx: TenantContext = Depends(tenant_context), page: PageParams = Depends(page_params),
                  channel: Annotated[Literal["stable", "beta", "dev"] | None, Query()] = None) -> OtaReleasePage:
    rows, after = service.page(ctx.session, channel, decode_cursor("ota_release", page.cursor), page.limit)
    return OtaReleasePage(items=[service.release_out(r) for r in rows], next_cursor=encode_cursor("ota_release", after))
