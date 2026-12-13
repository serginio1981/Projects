"""HTTP routes of rehearsal sessions: upload by the device, queries and download by people."""

from __future__ import annotations

import hashlib
import re
import shutil
import tempfile
from collections.abc import AsyncIterator
from dataclasses import dataclass
from pathlib import Path
from typing import Annotated, Any

from fastapi import APIRouter, Depends, Query, Request
from fastapi.responses import JSONResponse, StreamingResponse

from ..api.http import (
    UnitOfWork,
    get_container,
    get_uow,
    model_response,
    problem_responses,
    tenant_context,
)
from ..api.pagination import PageParams, decode_cursor, encode_cursor, page_params
from ..context import TenantContext
from ..errors import ApiProblem, conflict, not_found, payload_too_large
from . import service
from .schemas import PlanSummaryOut, SessionOut, SessionPage, UploadOut

router = APIRouter(prefix="/api/v1/sessions", tags=["sessions"])
device_router = APIRouter(prefix="/api/v1/device/sessions", tags=["device-api"])

_UUID = re.compile(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\Z")

LOG_REQUEST_DOC: dict[str, Any] = {
    "requestBody": {
        "required": True,
        "content": {media: {"schema": {"type": "string", "format": "binary"}} for media in service.MEDIA_TYPES},
        "description": "The session log exactly as written by the device (JSON Lines, contracts/specs/session-log.md).",
    }
}


def _session_id(value: str) -> str:
    if not _UUID.match(value):
        raise not_found("session")
    return value


@dataclass(frozen=True)
class UploadedLog:
    path: Path
    size: int
    sha256: str


async def log_upload(request: Request) -> AsyncIterator[UploadedLog]:
    """Stream the body to a private temporary file with a size limit; removed after the request."""
    media = request.headers.get("content-type", "").split(";", 1)[0].strip().lower()
    if media not in service.MEDIA_TYPES:
        raise ApiProblem(415, "unsupported_media_type", "Unsupported Media Type",
                         "the body must be application/x-ndjson")
    settings = get_container(request).settings
    limit = settings.session_log_max_bytes
    declared = request.headers.get("content-length")
    if declared is not None and declared.isdigit() and int(declared) > limit:
        raise payload_too_large("log_too_large", f"the log exceeds {limit} bytes")
    workdir = Path(tempfile.mkdtemp(prefix="starkpel-session-", dir=settings.temp_dir))
    try:
        target = workdir / "log.jsonl"
        digest = hashlib.sha256()
        total = 0
        with target.open("wb") as out:
            async for chunk in request.stream():
                total += len(chunk)
                if total > limit:
                    raise payload_too_large("log_too_large", f"the log exceeds {limit} bytes")
                digest.update(chunk)
                out.write(chunk)
        request.state.body_sha256 = digest.hexdigest()
        yield UploadedLog(target, total, digest.hexdigest())
    finally:
        shutil.rmtree(workdir, ignore_errors=True)


@device_router.put("/{session_id}/log", response_model=UploadOut, openapi_extra=LOG_REQUEST_DOC,
                   responses=problem_responses(404, 409, 413, 415, 422))
def upload_log(session_id: str, ctx: TenantContext = Depends(tenant_context), uow: UnitOfWork = Depends(get_uow),
               upload: UploadedLog = Depends(log_upload)) -> JSONResponse:
    """Upload the log of a session of the calling device. 201 when received now, 200 when the same
    bytes were already received (idempotent by session_id)."""
    result = service.upload(ctx, _session_id(session_id), upload.path, upload.size, upload.sha256)
    response = model_response(UploadOut(session=service.session_out(result.session),
                                        chain=service.chain_out(result.chain)), 201 if result.created else 200)
    uow.commit()
    return response


@router.get("", response_model=SessionPage, responses=problem_responses(400))
def list_sessions(ctx: TenantContext = Depends(tenant_context), uow: UnitOfWork = Depends(get_uow),
                  page: PageParams = Depends(page_params),
                  device_id: Annotated[str | None, Query(max_length=64)] = None,
                  case_id: Annotated[str | None, Query(max_length=36)] = None,
                  ticket_id: Annotated[str | None, Query(max_length=36)] = None,
                  status: Annotated[str | None, Query(max_length=24)] = None) -> SessionPage:
    filters = {"device_id": device_id, "case_id": case_id, "ticket_id": ticket_id, "status": status}
    rows, after = service.page(ctx.repo, filters, decode_cursor("session", page.cursor), page.limit)
    ctx.audit("session.list", "session", None)  # reads of session data are audited (part A, section 4)
    uow.commit()
    return SessionPage(items=[service.session_out(r) for r in rows], next_cursor=encode_cursor("session", after))


@router.get("/{session_id}", response_model=SessionOut, responses=problem_responses(404))
def get_session(session_id: str, ctx: TenantContext = Depends(tenant_context),
                uow: UnitOfWork = Depends(get_uow)) -> SessionOut:
    row = service.get_session(ctx.repo, _session_id(session_id))
    ctx.audit("session.read", "session", session_id)
    uow.commit()
    return service.session_out(row)


@router.get("/{session_id}/plan-summary", response_model=PlanSummaryOut, responses=problem_responses(404, 409))
def get_plan_summary(session_id: str, ctx: TenantContext = Depends(tenant_context),
                     uow: UnitOfWork = Depends(get_uow)) -> PlanSummaryOut:
    row = service.get_session(ctx.repo, _session_id(session_id), with_file=True)
    if row.summary is None:
        raise conflict("not_interpreted", "the log has schema errors or an unknown format: it is stored but not "
                       "summarised")
    ctx.audit("session.read_summary", "session", session_id)
    uow.commit()
    return PlanSummaryOut(session_id=row.session_id, summary=row.summary)


@router.get("/{session_id}/log", response_class=StreamingResponse,
            responses={200: {"content": {"application/x-ndjson": {"schema": {"type": "string", "format": "binary"}}},
                             "description": "The original log, byte for byte."}, **problem_responses(404)})
def download_log(session_id: str, ctx: TenantContext = Depends(tenant_context),
                 uow: UnitOfWork = Depends(get_uow)) -> StreamingResponse:
    row = service.get_session(ctx.repo, _session_id(session_id), with_file=True)
    stream = service.open_log(ctx, row)
    ctx.audit("session.download", "session", session_id)
    uow.commit()
    return StreamingResponse(stream, media_type="application/x-ndjson",
                             headers={"Content-Length": str(row.log_bytes), "ETag": f'"{row.log_sha256}"',
                                      "Cache-Control": "private, no-store"})
