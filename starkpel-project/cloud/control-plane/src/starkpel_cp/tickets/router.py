"""HTTP routes of rehearsal tickets."""

from __future__ import annotations

from typing import Annotated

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
from . import service
from .schemas import TicketCreate, TicketOut, TicketPage, TicketRevoke

router = APIRouter(prefix="/api/v1/tickets", tags=["tickets"])


@router.post("", status_code=201, response_model=TicketOut, openapi_extra=json_request_doc(TicketCreate),
             responses=problem_responses(400, 404, 409, 413, 415, 422, 503))
def issue_ticket(request: Request, ctx: TenantContext = Depends(tenant_context), uow: UnitOfWork = Depends(get_uow),
                 body: TicketCreate = Depends(json_body(TicketCreate))) -> JSONResponse:
    idem = idempotency_for(request, ctx, "ticket.issue")
    if (replayed := idem.replay()) is not None:
        return replayed
    ticket = service.issue(ctx, body)
    response = model_response(service.ticket_out(ticket, ctx), 201, row_version=ticket.row_version,
                              location=f"/api/v1/tickets/{ticket.ticket_id}")
    idem.remember(response, ctx.now())
    uow.commit()
    return response


@router.get("", response_model=TicketPage, responses=problem_responses(400))
def list_tickets(ctx: TenantContext = Depends(tenant_context), page: PageParams = Depends(page_params),
                 device_id: Annotated[str | None, Query(max_length=64)] = None,
                 case_id: Annotated[str | None, Query(max_length=36)] = None) -> TicketPage:
    rows, after = service.page(ctx.repo, device_id, case_id, decode_cursor("ticket", page.cursor), page.limit)
    return TicketPage(items=[service.ticket_out(t, ctx) for t in rows], next_cursor=encode_cursor("ticket", after))


@router.get("/{ticket_id}", response_model=TicketOut, responses=problem_responses(404))
def get_ticket(ticket_id: str, ctx: TenantContext = Depends(tenant_context)) -> JSONResponse:
    ticket = service.get_ticket(ctx.repo, ticket_id)
    return model_response(service.ticket_out(ticket, ctx), row_version=ticket.row_version)


@router.post("/{ticket_id}/revoke", response_model=TicketOut, openapi_extra=json_request_doc(TicketRevoke),
             responses=problem_responses(400, 404, 409, 412, 415, 422, 428))
def revoke_ticket(ticket_id: str, request: Request, ctx: TenantContext = Depends(tenant_context),
                  uow: UnitOfWork = Depends(get_uow),
                  body: TicketRevoke = Depends(json_body(TicketRevoke))) -> JSONResponse:
    ticket = service.get_ticket(ctx.repo, ticket_id)
    require_if_match(request, ticket.row_version)
    service.revoke(ctx, ticket, body.reason)
    ctx.session.flush()
    response = model_response(service.ticket_out(ticket, ctx), row_version=ticket.row_version)
    uow.commit()
    return response
