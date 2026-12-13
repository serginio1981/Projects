"""HTTP routes of device commands."""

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
    tenant_context,
)
from ..api.pagination import PageParams, decode_cursor, encode_cursor, page_params
from ..context import TenantContext
from ..devices.service import get_device
from . import service
from .schemas import CommandCreate, CommandOut, CommandPage

router = APIRouter(prefix="/api/v1/devices/{device_id}/commands", tags=["commands"])


@router.post("", status_code=201, response_model=CommandOut, openapi_extra=json_request_doc(CommandCreate),
             responses=problem_responses(400, 404, 409, 413, 415, 422))
def create_command(device_id: str, request: Request, ctx: TenantContext = Depends(tenant_context),
                   uow: UnitOfWork = Depends(get_uow),
                   body: CommandCreate = Depends(json_body(CommandCreate))) -> JSONResponse:
    device = get_device(ctx.repo, device_id)
    idem = idempotency_for(request, ctx, f"device.command/{device_id}")
    if (replayed := idem.replay()) is not None:
        return replayed
    command = service.create(ctx, device, body)
    response = model_response(service.command_out(command), 201,
                              location=f"/api/v1/devices/{device_id}/commands/{command.cmd_id}")
    idem.remember(response, ctx.now())
    uow.commit()
    return response


@router.get("", response_model=CommandPage, responses=problem_responses(400, 404))
def list_commands(device_id: str, ctx: TenantContext = Depends(tenant_context),
                  page: PageParams = Depends(page_params)) -> CommandPage:
    get_device(ctx.repo, device_id)
    rows, after = service.page(ctx.repo, device_id, decode_cursor("command", page.cursor), page.limit)
    return CommandPage(items=[service.command_out(c) for c in rows], next_cursor=encode_cursor("command", after))


@router.get("/{cmd_id}", response_model=CommandOut, responses=problem_responses(404))
def get_command(device_id: str, cmd_id: str, ctx: TenantContext = Depends(tenant_context)) -> CommandOut:
    get_device(ctx.repo, device_id)
    return service.command_out(service.get_command(ctx.repo, device_id, cmd_id))
