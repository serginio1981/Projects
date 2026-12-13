"""Exception handlers (uniform problem+json), auditing of refused requests, and the request-id
and access-log middleware. Logs never contain tokens, bodies, query strings or case content."""

from __future__ import annotations

import logging
import re
import time
import uuid
from typing import Any

from fastapi import FastAPI, Request
from fastapi.exceptions import RequestValidationError
from fastapi.responses import JSONResponse
from sqlalchemy.exc import IntegrityError
from sqlalchemy.orm.exc import StaleDataError
from starlette.datastructures import MutableHeaders
from starlette.exceptions import HTTPException as StarletteHTTPException
from starlette.types import ASGIApp, Message, Receive, Scope, Send

from ..audit import service as audit
from ..errors import ApiProblem, conflict
from ..tenancy.scope import bind_tenant
from .http import request_id, sanitize_errors

log = logging.getLogger("starkpel_cp")
access_log = logging.getLogger("starkpel_cp.access")

REQUEST_ID_HEADER = "X-Request-ID"
_REQUEST_ID_PATTERN = re.compile(r"^[A-Za-z0-9._-]{8,64}\Z")
_HTTP_CODES = {404: "route_not_found", 405: "method_not_allowed", 400: "bad_request"}


def audit_refusal(request: Request, status: int, code: str) -> None:
    """Record a refused request of a known tenant caller in that tenant's chain (separate transaction:
    the request's own transaction was rolled back)."""
    tenant_id = getattr(request.state, "audit_tenant", None)
    rule = getattr(request.state, "rule", None)
    principal = getattr(request.state, "principal", None)
    if status == 401 or not tenant_id or rule is None or principal is None or not rule.action:
        return
    container = request.app.state.container
    resource_id = request.path_params.get(rule.resource_param) if rule.resource_param else None
    try:
        with container.session_factory() as session:
            bind_tenant(session, tenant_id)
            audit.append(
                session, tenant_id,
                actor=audit.Actor(principal.kind, principal.subject, tuple(sorted(principal.roles))),
                action=rule.action, resource_type=rule.resource, resource_id=resource_id,
                outcome="denied" if status == 403 else "rejected", at=container.clock.now(), code=code,
                request_id=request_id(request),
            )
            session.commit()
    except Exception:  # an audit failure must not hide the original answer; it is logged
        log.exception("could not audit a refused request (request_id=%s)", request_id(request))


def _problem(request: Request, problem: ApiProblem) -> JSONResponse:
    if problem.status >= 400:
        audit_refusal(request, problem.status, problem.code)
    if problem.status >= 500:
        log.error("problem %s on %s (request_id=%s)", problem.code, _route(request), request_id(request))
    return problem.response(request_id(request))


def _route(request: Request) -> str:
    route = request.scope.get("route")
    return getattr(route, "path", "<unmatched>")


def install_exception_handlers(app: FastAPI) -> None:
    @app.exception_handler(ApiProblem)
    def _api_problem(request: Request, exc: ApiProblem) -> JSONResponse:
        return _problem(request, exc)

    @app.exception_handler(RequestValidationError)
    def _validation(request: Request, exc: RequestValidationError) -> JSONResponse:
        problem = ApiProblem(422, "validation_error", "Unprocessable Content", "the request does not validate",
                             errors=sanitize_errors(exc.errors()))
        return _problem(request, problem)

    @app.exception_handler(StarletteHTTPException)
    def _http(request: Request, exc: StarletteHTTPException) -> JSONResponse:
        code = _HTTP_CODES.get(exc.status_code, f"http_{exc.status_code}")
        problem = ApiProblem(exc.status_code, code, str(exc.detail) if exc.status_code < 500 else "Error",
                             headers=dict(exc.headers or {}))
        return _problem(request, problem)

    @app.exception_handler(StaleDataError)
    def _stale(request: Request, exc: StaleDataError) -> JSONResponse:
        return _problem(request, conflict("concurrent_modification",
                                          "the resource was modified by another request; read it again"))

    @app.exception_handler(IntegrityError)
    def _integrity(request: Request, exc: IntegrityError) -> JSONResponse:
        log.info("integrity conflict on %s (request_id=%s)", _route(request), request_id(request))
        return _problem(request, conflict("integrity_conflict",
                                          "the request conflicts with existing data (for instance a duplicate)"))


class RequestContextMiddleware:
    """Assigns a request id (kept from ``X-Request-ID`` when well formed), returns it in the response
    and writes one access-log line: method, route template, status, duration, request id."""

    def __init__(self, app: ASGIApp) -> None:
        self.app = app

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        if scope["type"] != "http":
            await self.app(scope, receive, send)
            return
        incoming = dict(scope.get("headers") or []).get(b"x-request-id", b"").decode("latin-1")
        rid = incoming if _REQUEST_ID_PATTERN.match(incoming) else str(uuid.uuid4())
        scope.setdefault("state", {})["request_id"] = rid
        started = time.perf_counter()
        status: dict[str, Any] = {"code": 500}

        async def send_wrapper(message: Message) -> None:
            if message["type"] == "http.response.start":
                status["code"] = message["status"]
                MutableHeaders(scope=message).append(REQUEST_ID_HEADER, rid)
            await send(message)

        try:
            await self.app(scope, receive, send_wrapper)
        finally:
            route = scope.get("route")
            access_log.info("%s %s %s %.1fms request_id=%s", scope.get("method"), getattr(route, "path", "<unmatched>"),
                            status["code"], (time.perf_counter() - started) * 1000, rid)
