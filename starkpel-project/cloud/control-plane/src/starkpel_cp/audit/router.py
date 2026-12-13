"""HTTP routes of the audit log (tenant administrators of the tenant only)."""

from __future__ import annotations

from fastapi import APIRouter, Depends, Query

from ..api.http import UnitOfWork, get_uow, problem_responses, tenant_context
from ..api.pagination import PageParams, decode_cursor, encode_cursor, page_params
from ..context import TenantContext
from . import service
from .schemas import AuditEventOut, AuditPage, ChainVerdictOut

router = APIRouter(prefix="/api/v1/audit", tags=["audit"])


@router.get("/events", response_model=AuditPage, responses=problem_responses(400))
def list_audit_events(
    ctx: TenantContext = Depends(tenant_context),
    page: PageParams = Depends(page_params),
    action: str | None = Query(default=None, max_length=64),
    resource_type: str | None = Query(default=None, max_length=32),
    resource_id: str | None = Query(default=None, max_length=128),
    actor_id: str | None = Query(default=None, max_length=128),
) -> AuditPage:
    events, after = service.list_events(ctx.session, ctx.tenant_id, after_seq=decode_cursor("audit", page.cursor),
                                        limit=page.limit, action=action, resource_type=resource_type,
                                        resource_id=resource_id, actor_id=actor_id)
    return AuditPage(items=[AuditEventOut.of(e) for e in events], next_cursor=encode_cursor("audit", after))


@router.get("/verify", response_model=ChainVerdictOut)
def verify_audit_chain(ctx: TenantContext = Depends(tenant_context),
                       uow: UnitOfWork = Depends(get_uow)) -> ChainVerdictOut:
    verdict = service.verify_chain(ctx.session, ctx.tenant_id)
    ctx.audit("audit.verify", "audit", None, outcome="success" if verdict.intact else "error",
              code=None if verdict.intact else "chain_broken")
    uow.commit()
    return ChainVerdictOut(intact=verdict.intact, events_checked=verdict.events_checked,
                           first_bad_seq=verdict.first_bad_seq, reason=verdict.reason)
