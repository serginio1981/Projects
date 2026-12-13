"""HTTP routes of the bundles module: upload by preparers, download by people and devices."""

from __future__ import annotations

from fastapi import APIRouter, Depends, Request
from fastapi.responses import JSONResponse, StreamingResponse

from ..api.http import (
    TAR_REQUEST_DOC,
    UnitOfWork,
    UploadedArchive,
    check_sha256_param,
    get_uow,
    idempotency_for,
    model_response,
    problem_responses,
    require_if_match,
    tar_upload,
    tenant_context,
)
from ..api.pagination import PageParams, decode_cursor, encode_cursor, page_params
from ..cases import service as cases
from ..context import TenantContext
from ..errors import not_found
from . import service
from .models import Bundle
from .schemas import BundleOut, BundlePage

router = APIRouter(tags=["bundles"])
device_router = APIRouter(tags=["device"])

_BINARY = {200: {"content": {"application/octet-stream": {"schema": {"type": "string", "format": "binary"}}},
                 "description": "The stored bytes, unchanged."}}
_JSON_FILE = {200: {"content": {"application/json": {"schema": {"type": "object"}}},
                    "description": "manifest.json, byte for byte as signed."}}


@router.post("/api/v1/cases/{case_id}/bundles", status_code=201, response_model=BundleOut,
             openapi_extra=TAR_REQUEST_DOC, responses=problem_responses(400, 404, 409, 412, 413, 415, 422, 428))
def upload_bundle(case_id: str, request: Request, ctx: TenantContext = Depends(tenant_context),
                  uow: UnitOfWork = Depends(get_uow),
                  archive: UploadedArchive = Depends(tar_upload)) -> JSONResponse:
    idem = idempotency_for(request, ctx, "bundle.upload")
    if (replayed := idem.replay()) is not None:
        return replayed
    case = cases.get_case(ctx.repo, case_id)
    require_if_match(request, case.row_version)
    result = service.upload(ctx, case, archive)
    response = model_response(service.bundle_out(ctx.repo, result.bundle, case), 201, row_version=case.row_version,
                              location=f"/api/v1/bundles/{result.bundle.manifest_sha256}")
    idem.remember(response, ctx.now())
    try:
        uow.commit()
    except BaseException:
        result.discard()
        raise
    return response


@router.get("/api/v1/cases/{case_id}/bundles", response_model=BundlePage, responses=problem_responses(400, 404))
def list_bundles(case_id: str, ctx: TenantContext = Depends(tenant_context), uow: UnitOfWork = Depends(get_uow),
                 page: PageParams = Depends(page_params)) -> BundlePage:
    case = cases.get_case(ctx.repo, case_id)
    rows, after = ctx.repo.page(Bundle, Bundle.case_id == case_id, after=decode_cursor("bundle", page.cursor),
                                limit=page.limit, id_column=Bundle.id)
    ctx.audit("bundle.list", "case", case_id)
    uow.commit()
    return BundlePage(items=[service.bundle_summary(b, case) for b in rows], next_cursor=encode_cursor("bundle", after))


@router.get("/api/v1/bundles/{manifest_sha256}", response_model=BundleOut, responses=problem_responses(404))
def get_bundle(manifest_sha256: str, ctx: TenantContext = Depends(tenant_context),
               uow: UnitOfWork = Depends(get_uow)) -> BundleOut:
    bundle, case = service.get_bundle(ctx.repo, check_sha256_param(manifest_sha256, "bundle"))
    ctx.audit("bundle.read", "bundle", manifest_sha256)
    uow.commit()
    return service.bundle_out(ctx.repo, bundle, case)


def _download(ctx: TenantContext, uow: UnitOfWork, manifest_sha256: str, part: str, *, device: bool,
              ) -> StreamingResponse:
    bundle, case = service.get_bundle(ctx.repo, check_sha256_param(manifest_sha256, "bundle"))
    if device and not service.device_may_download(ctx, bundle, case):
        raise not_found("bundle")  # the same answer as for a bundle that does not exist
    download = service.object_for(ctx.repo, bundle, part)
    stream = service.open_stream(ctx, download)
    ctx.audit("bundle.device_download" if device else "bundle.download", "bundle", manifest_sha256)
    uow.commit()
    return StreamingResponse(stream, media_type=download.media_type,
                             headers={"Content-Length": str(download.size), "ETag": f'"{download.etag}"',
                                      "Cache-Control": "private, no-store"})


@router.get("/api/v1/bundles/{manifest_sha256}/manifest.json", response_class=StreamingResponse,
            responses={**_JSON_FILE, **problem_responses(404)})
def download_manifest(manifest_sha256: str, ctx: TenantContext = Depends(tenant_context),
                      uow: UnitOfWork = Depends(get_uow)) -> StreamingResponse:
    return _download(ctx, uow, manifest_sha256, "manifest.json", device=False)


@router.get("/api/v1/bundles/{manifest_sha256}/manifest.sig", response_class=StreamingResponse,
            responses={**_BINARY, **problem_responses(404)})
def download_signature(manifest_sha256: str, ctx: TenantContext = Depends(tenant_context),
                       uow: UnitOfWork = Depends(get_uow)) -> StreamingResponse:
    return _download(ctx, uow, manifest_sha256, "manifest.sig", device=False)


@router.get("/api/v1/bundles/{manifest_sha256}/blobs/{blob_file}", response_class=StreamingResponse,
            responses={**_BINARY, **problem_responses(404)})
def download_blob(manifest_sha256: str, blob_file: str, ctx: TenantContext = Depends(tenant_context),
                  uow: UnitOfWork = Depends(get_uow)) -> StreamingResponse:
    return _download(ctx, uow, manifest_sha256, "blobs/" + blob_file, device=False)


@device_router.get("/api/v1/device/bundles/{manifest_sha256}/manifest.json", response_class=StreamingResponse,
                   responses={**_JSON_FILE, **problem_responses(404)})
def device_download_manifest(manifest_sha256: str, ctx: TenantContext = Depends(tenant_context),
                             uow: UnitOfWork = Depends(get_uow)) -> StreamingResponse:
    return _download(ctx, uow, manifest_sha256, "manifest.json", device=True)


@device_router.get("/api/v1/device/bundles/{manifest_sha256}/manifest.sig", response_class=StreamingResponse,
                   responses={**_BINARY, **problem_responses(404)})
def device_download_signature(manifest_sha256: str, ctx: TenantContext = Depends(tenant_context),
                              uow: UnitOfWork = Depends(get_uow)) -> StreamingResponse:
    return _download(ctx, uow, manifest_sha256, "manifest.sig", device=True)


@device_router.get("/api/v1/device/bundles/{manifest_sha256}/blobs/{blob_file}", response_class=StreamingResponse,
                   responses={**_BINARY, **problem_responses(404)})
def device_download_blob(manifest_sha256: str, blob_file: str, ctx: TenantContext = Depends(tenant_context),
                         uow: UnitOfWork = Depends(get_uow)) -> StreamingResponse:
    return _download(ctx, uow, manifest_sha256, "blobs/" + blob_file, device=True)
