"""HTTP routes of the retention module."""

from __future__ import annotations

from fastapi import APIRouter, Depends

from ..api.http import problem_responses, tenant_context
from ..api.pagination import PageParams, decode_cursor, encode_cursor, page_params
from ..context import TenantContext
from .models import DeletionRecord
from .schemas import DeletionOut, DeletionPage

router = APIRouter(prefix="/api/v1/deletions", tags=["retention"])


@router.get("", response_model=DeletionPage, responses=problem_responses(400))
def list_deletions(ctx: TenantContext = Depends(tenant_context),
                   page: PageParams = Depends(page_params)) -> DeletionPage:
    rows, after = ctx.repo.page(DeletionRecord, after=decode_cursor("deletion", page.cursor), limit=page.limit,
                                id_column=DeletionRecord.id)
    return DeletionPage(items=[DeletionOut.of(r) for r in rows], next_cursor=encode_cursor("deletion", after))
