"""Tenant registry rules. Platform administrators manage tenants but never reach tenant data: the
only tenant-owned rows they write are audit events of the tenant they create or update, through
the explicit ``tenant_scope`` switch."""

from __future__ import annotations

from collections.abc import Sequence

from sqlalchemy import select

from ..audit import service as audit
from ..context import PlatformContext, TenantContext
from ..errors import conflict, not_found, unprocessable
from .models import Tenant
from .schemas import TenantCreate, TenantPolicyUpdate, TenantUpdate
from .scope import tenant_scope


def _audit_platform(pctx: PlatformContext, tenant_id: str, action: str) -> None:
    with tenant_scope(pctx.session, tenant_id):
        audit.append(pctx.session, tenant_id, actor=pctx.actor, action=action, resource_type="tenant",
                     resource_id=tenant_id, outcome="success", at=pctx.now(), request_id=pctx.request_id)


def create_tenant(pctx: PlatformContext, data: TenantCreate) -> Tenant:
    if pctx.session.scalars(select(Tenant).where(Tenant.tenant_id == data.tenant_id)).first() is not None:
        raise conflict("tenant_exists", "a tenant with this identifier exists")
    now = pctx.now()
    tenant = Tenant(tenant_id=data.tenant_id, display_name=data.display_name, status="active", created_at=now,
                    created_by=pctx.principal.subject, updated_at=now)
    pctx.session.add(tenant)
    pctx.session.flush()
    _audit_platform(pctx, tenant.tenant_id, "tenant.create")
    return tenant


def list_tenants(pctx: PlatformContext, after: int | None, limit: int) -> tuple[Sequence[Tenant], int | None]:
    stmt = select(Tenant)
    if after is not None:
        stmt = stmt.where(Tenant.id > after)
    rows = pctx.session.scalars(stmt.order_by(Tenant.id).limit(limit + 1)).all()
    if len(rows) > limit:
        return rows[:limit], rows[limit - 1].id
    return rows, None


def get_tenant(pctx: PlatformContext, tenant_id: str) -> Tenant:
    tenant = pctx.session.scalars(select(Tenant).where(Tenant.tenant_id == tenant_id)).first()
    if tenant is None:
        raise not_found("tenant")
    return tenant


def update_tenant(pctx: PlatformContext, tenant: Tenant, data: TenantUpdate) -> Tenant:
    if data.display_name is not None:
        tenant.display_name = data.display_name
    if data.status is not None:
        tenant.status = data.status
    tenant.updated_at = pctx.now()
    pctx.session.flush()
    _audit_platform(pctx, tenant.tenant_id, "tenant.update")
    return tenant


def own_tenant(ctx: TenantContext) -> Tenant:
    tenant = ctx.session.scalars(select(Tenant).where(Tenant.tenant_id == ctx.tenant_id)).one()
    return tenant


def update_policy(ctx: TenantContext, tenant: Tenant, data: TenantPolicyUpdate) -> Tenant:
    default = data.ticket_validity_default_s or tenant.ticket_validity_default_s
    maximum = data.ticket_validity_max_s or tenant.ticket_validity_max_s
    if default > maximum:
        raise unprocessable("invalid_policy", "the default ticket validity exceeds the maximum")
    tenant.ticket_validity_default_s = default
    tenant.ticket_validity_max_s = maximum
    tenant.updated_at = ctx.now()
    ctx.session.flush()
    ctx.audit("tenant.policy_update", "tenant", ctx.tenant_id)
    return tenant
