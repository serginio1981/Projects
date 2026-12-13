"""HTTP plumbing shared by every router: unit of work, authentication and authorization, request
bodies, ETags.

Order of a request (all routes): request id middleware -> ``authorize`` (global dependency:
permission rule of the route, token, scope, role) -> body parsing (strict JSON or tar upload) ->
endpoint -> explicit commit. Authorization therefore always runs before the body is parsed.
"""

from __future__ import annotations

import hashlib
import re
import shutil
import tempfile
from collections.abc import AsyncIterator, Callable, Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from fastapi import Depends, Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel, ValidationError
from sqlalchemy import select
from sqlalchemy.orm import Session

from ..container import Container
from ..context import PlatformContext, TenantContext
from ..contracts import StrictJsonError, strict_json_loads
from ..errors import (
    ApiProblem,
    bad_request,
    forbidden,
    payload_too_large,
    precondition_failed,
    precondition_required,
    unauthorized,
)
from ..security.jwt import TokenError
from ..security.permissions import Rule, rule_for
from ..security.principal import Principal
from ..security.roles import PLATFORM_ADMIN
from ..security.users import touch_user
from ..tenancy.models import Tenant
from ..tenancy.scope import bind_tenant
from .idempotency import Idempotency


class UnitOfWork:
    """One database session (and transaction) per request. Endpoints commit explicitly."""

    def __init__(self, session: Session) -> None:
        self.session = session

    def commit(self) -> None:
        self.session.commit()


def get_container(request: Request) -> Container:
    return request.app.state.container


def request_id(request: Request) -> str | None:
    return getattr(request.state, "request_id", None)


def get_uow(request: Request) -> Iterator[UnitOfWork]:
    session = get_container(request).session_factory()
    try:
        yield UnitOfWork(session)
    finally:
        session.rollback()  # no-op after an explicit commit; discards everything on errors
        session.close()


# --- authentication and authorization ---------------------------------------------------------


def _bearer_token(request: Request) -> str:
    header = request.headers.get("authorization")
    if not header:
        raise unauthorized("missing_token", "a bearer token is required")
    scheme, _, token = header.partition(" ")
    if scheme.lower() != "bearer" or not token.strip():
        raise unauthorized("invalid_token", "the Authorization header must be 'Bearer <token>'")
    return token.strip()


def _tenant_is_active(session: Session, tenant_id: str) -> bool:
    found = session.scalars(
        select(Tenant.id).where(Tenant.tenant_id == tenant_id, Tenant.status == "active")
    ).first()
    return found is not None


def authorize(request: Request, uow: UnitOfWork = Depends(get_uow)) -> None:
    """Global dependency: applies the permission matrix to every route (fails closed)."""
    container = get_container(request)
    route = request.scope.get("route")
    rule = rule_for(request.method, getattr(route, "path", ""))
    if rule is None:
        raise ApiProblem(500, "permission_rule_missing", "Internal Server Error",
                         "this route has no permission rule")
    request.state.rule = rule
    if rule.scope == "public":
        return
    try:
        principal = container.verifier.verify(_bearer_token(request))
    except TokenError as exc:
        raise unauthorized(exc.code, exc.detail) from exc
    request.state.principal = principal
    if rule.scope == "platform":
        if principal.kind != "user" or PLATFORM_ADMIN not in principal.roles:
            raise forbidden()
        return
    if principal.tenant_id is None:
        raise forbidden("the token carries no tenant")
    if not _tenant_is_active(uow.session, principal.tenant_id):
        raise unauthorized("unknown_tenant", "the tenant of the token is not registered")
    request.state.audit_tenant = principal.tenant_id  # from here on, failures are audited
    expected_kind = "device" if rule.scope == "device" else "user"
    if principal.kind != expected_kind or not principal.has_any(rule.roles):
        raise forbidden()
    bind_tenant(uow.session, principal.tenant_id)
    if principal.kind == "user":
        touch_user(container.session_factory, principal, container.clock.now(),
                   container.settings.user_ref_refresh_s)


def _principal(request: Request) -> Principal:
    principal = getattr(request.state, "principal", None)
    if principal is None:
        raise ApiProblem(500, "authorization_missing", "Internal Server Error", "no verified caller")
    return principal


def tenant_context(request: Request, uow: UnitOfWork = Depends(get_uow)) -> TenantContext:
    principal = _principal(request)
    rule: Rule = request.state.rule
    if rule.scope not in {"tenant", "device"} or principal.tenant_id is None:
        raise ApiProblem(500, "authorization_missing", "Internal Server Error", "route is not tenant scoped")
    ctx = TenantContext(uow.session, principal.tenant_id, principal, get_container(request), request_id(request))
    if principal.kind == "device":
        for check in ctx.container.hooks.device_checks:
            check(ctx)
    return ctx


def platform_context(request: Request, uow: UnitOfWork = Depends(get_uow)) -> PlatformContext:
    principal = _principal(request)
    if request.state.rule.scope != "platform":
        raise ApiProblem(500, "authorization_missing", "Internal Server Error", "route is not platform scoped")
    return PlatformContext(uow.session, principal, get_container(request), request_id(request))


# --- request bodies -----------------------------------------------------------------------------


async def _read_limited(request: Request, limit: int) -> bytes:
    declared = request.headers.get("content-length")
    if declared is not None and declared.isdigit() and int(declared) > limit:
        raise payload_too_large("body_too_large", f"the body exceeds {limit} bytes")
    chunks: list[bytes] = []
    total = 0
    async for chunk in request.stream():
        total += len(chunk)
        if total > limit:
            raise payload_too_large("body_too_large", f"the body exceeds {limit} bytes")
        chunks.append(chunk)
    return b"".join(chunks)


def _media_type(request: Request) -> str:
    return request.headers.get("content-type", "").split(";", 1)[0].strip().lower()


def json_body[M: BaseModel](model: type[M]) -> Callable[..., Any]:
    """Dependency parsing a strict-JSON body into ``model`` (after authorization).

    Strict JSON (no duplicate keys, no NaN, no BOM) is the rule of the contracts; FastAPI's own body
    parsing would run before the authorization dependency and accept duplicate keys.
    """

    async def dependency(request: Request) -> M:
        if _media_type(request) != "application/json":
            raise ApiProblem(415, "unsupported_media_type", "Unsupported Media Type",
                             "the body must be application/json")
        raw = await _read_limited(request, get_container(request).settings.json_body_max_bytes)
        request.state.body_sha256 = hashlib.sha256(raw).hexdigest()
        try:
            data = strict_json_loads(raw)
        except StrictJsonError as exc:
            raise bad_request("malformed_json", str(exc)) from exc
        try:
            return model.model_validate(data)
        except ValidationError as exc:
            raise ApiProblem(422, "validation_error", "Unprocessable Content", "the body does not validate",
                             errors=sanitize_errors(exc.errors(include_input=False, include_url=False))) from exc

    dependency.__name__ = f"json_body_{model.__name__}"
    return dependency


def sanitize_errors(errors: Any) -> list[dict[str, Any]]:
    """Validation errors without the submitted values (they may contain free text)."""
    return [{"loc": [str(p) for p in e.get("loc", ())], "type": str(e.get("type")), "msg": str(e.get("msg"))}
            for e in errors]


def _inline_defs(node: Any, defs: dict[str, Any], depth: int = 0) -> Any:
    if depth > 16:
        raise ValueError("request models must not be recursive")
    if isinstance(node, dict):
        ref = node.get("$ref")
        if isinstance(ref, str) and ref.startswith("#/$defs/"):
            target = dict(defs[ref.removeprefix("#/$defs/")])
            target.update({k: v for k, v in node.items() if k != "$ref"})
            return _inline_defs(target, defs, depth + 1)
        return {k: _inline_defs(v, defs, depth) for k, v in node.items()}
    if isinstance(node, list):
        return [_inline_defs(v, defs, depth) for v in node]
    return node


def json_request_doc(model: type[BaseModel]) -> dict[str, Any]:
    """``openapi_extra`` documenting a ``json_body`` request. Nested models are inlined, because a
    ``#/$defs`` reference would not resolve inside the OpenAPI document."""
    schema = model.model_json_schema()
    defs = schema.pop("$defs", {})
    if defs:
        schema = _inline_defs(schema, defs)
    return {"requestBody": {"required": True, "content": {"application/json": {"schema": schema}}}}


@dataclass(frozen=True)
class UploadedArchive:
    path: Path
    size: int
    sha256: str
    workdir: Path


TAR_MEDIA_TYPE = "application/x-tar"


async def tar_upload(request: Request) -> AsyncIterator[UploadedArchive]:
    """Dependency streaming an ``application/x-tar`` body to a private temporary directory, with a
    size limit; the directory is removed after the request."""
    if _media_type(request) != TAR_MEDIA_TYPE:
        raise ApiProblem(415, "unsupported_media_type", "Unsupported Media Type",
                         f"the body must be {TAR_MEDIA_TYPE}")
    settings = get_container(request).settings
    limit = settings.bundle_max_upload_bytes
    declared = request.headers.get("content-length")
    if declared is not None and declared.isdigit() and int(declared) > limit:
        raise payload_too_large("archive_too_large", f"the archive exceeds {limit} bytes")
    workdir = Path(tempfile.mkdtemp(prefix="starkpel-upload-", dir=settings.temp_dir))
    try:
        target = workdir / "upload.tar"
        digest = hashlib.sha256()
        total = 0
        with target.open("wb") as out:
            async for chunk in request.stream():
                total += len(chunk)
                if total > limit:
                    raise payload_too_large("archive_too_large", f"the archive exceeds {limit} bytes")
                digest.update(chunk)
                out.write(chunk)
        request.state.body_sha256 = digest.hexdigest()
        yield UploadedArchive(target, total, digest.hexdigest(), workdir)
    finally:
        shutil.rmtree(workdir, ignore_errors=True)


TAR_REQUEST_DOC: dict[str, Any] = {
    "requestBody": {
        "required": True,
        "content": {TAR_MEDIA_TYPE: {"schema": {"type": "string", "format": "binary"}}},
        "description": "Uncompressed POSIX tar with manifest.json, manifest.sig and blobs/<name>.bin.",
    }
}


# --- ETags --------------------------------------------------------------------------------------


def etag(row_version: int) -> str:
    return f'"{row_version}"'


def require_if_match(request: Request, row_version: int) -> None:
    """Optimistic locking: the write must name the current version (``If-Match``)."""
    header = request.headers.get("if-match")
    if header is None:
        raise precondition_required()
    tags = {tag.strip() for tag in header.split(",")}
    if "*" in tags or etag(row_version) in tags:
        return
    raise precondition_failed()


# --- small validators -------------------------------------------------------------------------

SHA256_PATTERN = re.compile(r"^[0-9a-f]{64}\Z")


def check_sha256_param(value: str, resource: str) -> str:
    """Malformed identifiers in paths are answered like unknown ones (404)."""
    from ..errors import not_found

    if not SHA256_PATTERN.match(value):
        raise not_found(resource)
    return value


# --- responses ----------------------------------------------------------------------------------


def model_response(model: BaseModel, status_code: int = 200, *, row_version: int | None = None,
                   location: str | None = None) -> JSONResponse:
    """JSON response of a pydantic model, with ``ETag`` and ``Location`` when given."""
    headers: dict[str, str] = {}
    if row_version is not None:
        headers["ETag"] = etag(row_version)
    if location is not None:
        headers["Location"] = location
    return JSONResponse(model.model_dump(mode="json"), status_code=status_code, headers=headers)


PROBLEM_SCHEMA: dict[str, Any] = {
    "type": "object",
    "required": ["type", "title", "status", "code"],
    "properties": {
        "type": {"type": "string"},
        "title": {"type": "string"},
        "status": {"type": "integer"},
        "code": {"type": "string"},
        "detail": {"type": "string"},
        "request_id": {"type": "string"},
    },
}

_PROBLEM_TEXT = {
    400: "Malformed request (body, cursor or header).",
    401: "Missing, invalid or expired token.",
    403: "The roles of the caller do not allow this operation.",
    404: "Not found, or it belongs to another tenant.",
    409: "Conflict with the current state.",
    412: "If-Match does not name the current version.",
    413: "Body or archive too large.",
    415: "Unsupported media type.",
    422: "The body or the bundle does not validate.",
    428: "If-Match is required.",
}


def problem_responses(*statuses: int) -> dict[int | str, dict[str, Any]]:
    """OpenAPI ``responses`` entries for problem+json errors."""
    codes = sorted({401, 403, *statuses})
    return {code: {"description": _PROBLEM_TEXT.get(code, "Error."),
                   "content": {"application/problem+json": {"schema": {"$ref": "#/components/schemas/Problem"}}}}
            for code in codes}


def idempotency_for(request: Request, ctx: TenantContext, scope: str) -> Idempotency:
    """Idempotency of a creation by this caller of this tenant (``Idempotency-Key`` header)."""
    return Idempotency(request, ctx.session, scope, f"{ctx.tenant_id}/{ctx.principal.kind}/{ctx.principal.subject}")
