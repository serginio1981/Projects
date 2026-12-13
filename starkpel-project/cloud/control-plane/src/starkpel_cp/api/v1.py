"""Assembly of every module router (parts A and B); each route has its row in the permission matrix."""

from __future__ import annotations

from fastapi import APIRouter

from ..audit.router import router as audit_router
from ..bundles.router import device_router as device_bundle_router
from ..bundles.router import router as bundles_router
from ..cases.router import router as cases_router
from ..commands.router import router as commands_router
from ..devices.router import device_api as device_bootstrap_router
from ..devices.router import router as devices_router
from ..keys.router import router as keys_router
from ..ota.router import router as ota_router
from ..retention.router import router as retention_router
from ..sessions.router import device_router as device_sessions_router
from ..sessions.router import router as sessions_router
from ..shadow.router import router as shadow_router
from ..telemetry.router import router as telemetry_router
from ..tenancy.router import platform_router, tenant_router
from ..tickets.router import router as tickets_router
from .health import router as health_router

ROUTERS: tuple[APIRouter, ...] = (
    health_router,
    platform_router,
    tenant_router,
    keys_router,
    cases_router,
    bundles_router,
    device_bundle_router,
    audit_router,
    retention_router,
    # part B
    devices_router,
    device_bootstrap_router,
    shadow_router,
    commands_router,
    tickets_router,
    sessions_router,
    device_sessions_router,
    telemetry_router,
    ota_router,
)
