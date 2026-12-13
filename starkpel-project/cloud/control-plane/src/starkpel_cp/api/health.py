"""Liveness and readiness probes (public: they reveal nothing but up or down)."""

from __future__ import annotations

import logging

from fastapi import APIRouter, Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel
from sqlalchemy import text
from sqlalchemy.exc import SQLAlchemyError

from ..errors import ApiProblem
from ..storage.base import StorageError
from .http import get_container, request_id

router = APIRouter(tags=["health"])
log = logging.getLogger(__name__)


class HealthOut(BaseModel):
    status: str


@router.get("/healthz", response_model=HealthOut)
def healthz() -> HealthOut:
    """The process is alive."""
    return HealthOut(status="ok")


_NOT_READY = {"description": "The database or the object store is not reachable.",
              "content": {"application/problem+json": {"schema": {"$ref": "#/components/schemas/Problem"}}}}


@router.get("/readyz", response_model=HealthOut, responses={503: _NOT_READY})
def readyz(request: Request) -> JSONResponse:
    """The database and the object store answer."""
    container = get_container(request)
    try:
        with container.engine.connect() as connection:
            connection.execute(text("SELECT 1"))
        container.storage.ping()
    except (SQLAlchemyError, StorageError, OSError):
        log.warning("readiness check failed", exc_info=True)
        problem = ApiProblem(503, "not_ready", "Service Unavailable", "a dependency is not reachable")
        return problem.response(request_id(request))
    return JSONResponse({"status": "ready"})
