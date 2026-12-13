"""Application factory of the control plane (part A: foundation, cases and bundles; part B: fleet,
tickets, sessions, telemetry and OTA)."""

from __future__ import annotations

from collections.abc import Iterable
from typing import Any

from fastapi import APIRouter, Depends, FastAPI

from . import __version__
from .api.http import PROBLEM_SCHEMA, authorize
from .api.problems import RequestContextMiddleware, install_exception_handlers
from .api.v1 import ROUTERS
from .clock import Clock, SystemClock
from .config import Settings
from .container import Container
from .contracts import ContractSchemas
from .db import make_engine, make_session_factory
from .hooks import Hooks
from .keys.provider import KeyProvider, provider_from_settings
from .security.jwt import JwtVerifier, TrustedIssuer
from .security.permissions import rule_for
from .security.roles import DEVICE, PERSON_ROLES
from .storage import store_from_settings
from .storage.base import ObjectStore
from .tenancy.scope import install_tenant_guard

DESCRIPTION = (
    "Research prototype. Not a medical device. Not for clinical decisions. "
    "Control plane: tenants, signing keys, cases, bundles, audit and retention (part A); devices, "
    "enrollment, shadow, commands, rehearsal tickets, sessions, telemetry, alerts and OTA (part B)."
)


def build_verifier(settings: Settings) -> JwtVerifier:
    """Trust the identity provider and, when configured, the issuer of device tokens."""
    algorithms = frozenset(settings.jwt_algorithms)
    issuers = [TrustedIssuer(settings.jwt_issuer, settings.jwt_audience, settings.load_jwks(), algorithms,
                             "user", frozenset(PERSON_ROLES))]
    device_jwks = settings.load_device_jwks()
    if device_jwks is not None:
        assert settings.device_token_issuer is not None and settings.device_token_audience is not None
        issuers.append(TrustedIssuer(settings.device_token_issuer, settings.device_token_audience, device_jwks,
                                     algorithms, "device", frozenset({DEVICE})))
    return JwtVerifier(issuers, settings.jwt_leeway_s)


def install_part_b(container: Container) -> None:
    """Trust the device access tokens this control plane mints, and register the hooks that keep
    devices consistent with the case lifecycle (``hooks.Hooks``)."""
    from .devices.service import device_token_jwks
    from .shadow import service as shadow

    if container.keys is not None:
        settings = container.settings
        container.verifier.add_issuer(TrustedIssuer(
            settings.device_access_token_issuer, settings.device_access_token_audience,
            device_token_jwks(container.keys), frozenset({"EdDSA"}), "device", frozenset({DEVICE})))
    hooks = container.hooks
    hooks.on_case_withdrawn.append(shadow.on_case_withdrawn)
    hooks.on_case_archived.append(shadow.on_case_archived)
    hooks.before_case_deleted.append(shadow.before_case_deleted)
    if hooks.device_bundle_access is None:
        hooks.device_bundle_access = shadow.device_bundle_access
    hooks.device_checks.append(shadow.device_must_be_active)


def create_app(
    settings: Settings | None = None,
    *,
    clock: Clock | None = None,
    storage: ObjectStore | None = None,
    hooks: Hooks | None = None,
    keys: KeyProvider | None = None,
    extra_routers: Iterable[APIRouter] = (),
) -> FastAPI:
    """Build the application. ``extra_routers`` is how part B mounts its modules (each route needs a
    row in ``security.permissions.PERMISSIONS``)."""
    container = build_container(settings, clock=clock, storage=storage, hooks=hooks, keys=keys)
    app = build_fastapi(extra_routers)
    app.state.container = container
    return app


def build_container(
    settings: Settings | None = None,
    *,
    clock: Clock | None = None,
    storage: ObjectStore | None = None,
    hooks: Hooks | None = None,
    keys: KeyProvider | None = None,
) -> Container:
    """The runtime state shared by the API and the MQTT bridge (same domain code, same rules)."""
    settings = settings if settings is not None else Settings()  # type: ignore[call-arg]
    engine = make_engine(settings.database_url, echo=settings.database_echo)
    session_factory = make_session_factory(engine)
    install_tenant_guard(session_factory)
    container = Container(
        settings=settings,
        engine=engine,
        session_factory=session_factory,
        verifier=build_verifier(settings),
        schemas=ContractSchemas(settings.contracts_dir),
        storage=storage if storage is not None else store_from_settings(settings),
        clock=clock if clock is not None else SystemClock(),
        hooks=hooks if hooks is not None else Hooks(),
        keys=keys if keys is not None else provider_from_settings(settings.key_provider_local_dir),
    )
    install_part_b(container)
    return container


def build_fastapi(extra_routers: Iterable[APIRouter] = ()) -> FastAPI:
    """The routes, error handlers and middleware, without runtime state (used for OpenAPI too)."""
    app = FastAPI(
        title="Starkpel control plane",
        version=__version__,
        description=DESCRIPTION,
        dependencies=[Depends(authorize)],
        openapi_url=None,  # no unauthenticated schema endpoint; scripts/export_openapi.py writes it
        docs_url=None,
        redoc_url=None,
    )
    for router in (*ROUTERS, *extra_routers):
        app.include_router(router)
    install_exception_handlers(app)
    app.add_middleware(RequestContextMiddleware)
    return app


def openapi_document(extra_routers: Iterable[APIRouter] = ()) -> dict[str, Any]:
    """OpenAPI of the application, with the permission matrix of every operation
    (``x-starkpel-scope`` and ``x-starkpel-roles``) and the bearer scheme."""
    document = build_fastapi(extra_routers).openapi()
    components = document.setdefault("components", {})
    components.setdefault("schemas", {})["Problem"] = PROBLEM_SCHEMA
    components.setdefault("securitySchemes", {})["bearerAuth"] = {
        "type": "http", "scheme": "bearer", "bearerFormat": "JWT",
        "description": "Asymmetric JWT (alg pinned per key) with iss, aud, exp, sub; tenant_id and roles claims.",
    }
    for path, operations in document.get("paths", {}).items():
        for method, operation in operations.items():
            rule = rule_for(method.upper(), path)
            if rule is None:
                raise RuntimeError(f"no permission rule for {method.upper()} {path}")
            operation["x-starkpel-scope"] = rule.scope
            operation["x-starkpel-roles"] = sorted(rule.roles)
            if rule.scope != "public":
                operation["security"] = [{"bearerAuth": []}]
            responses = operation.get("responses", {})
            if "428" in responses:
                operation.setdefault("parameters", []).append(_IF_MATCH)
            idempotent = operation.pop("x-starkpel-idempotency", True)
            if method == "post" and "201" in responses and idempotent:
                operation.setdefault("parameters", []).append(_IDEMPOTENCY_KEY)
    return document


_IF_MATCH = {"name": "If-Match", "in": "header", "required": True,
             "description": "ETag of the resource as last read (optimistic locking).", "schema": {"type": "string"}}
_IDEMPOTENCY_KEY = {"name": "Idempotency-Key", "in": "header", "required": False,
                    "description": "Repeating a creation with the same key returns the first answer.",
                    "schema": {"type": "string", "pattern": "^[A-Za-z0-9._:-]{1,255}$"}}
