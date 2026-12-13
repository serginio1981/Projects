"""Tenant isolation enforced in the data layer.

Three mechanisms, all active at once:

1. Every tenant-owned model inherits :class:`TenantOwned` (a non-null, immutable ``tenant_id``).
2. Each session carries its tenant scope in ``session.info``. A guard on ``do_orm_execute`` adds
   ``tenant_id = <scope>`` to every ORM SELECT, UPDATE and DELETE that touches a tenant-owned
   model (``with_loader_criteria``), and **refuses** the statement when the session has no tenant
   scope. A guard on ``before_flush`` refuses to insert, modify or delete a tenant-owned row of
   another tenant, and any change of ``tenant_id``.
3. Services query through :class:`starkpel_cp.tenancy.repository.TenantRepository`, which also
   adds the filter explicitly.

A session gets its scope only from a verified token (``security.deps``) or, for the few platform
operations that write into one tenant's audit chain, through :func:`tenant_scope`, which is the
single, explicit way to switch scope.
"""

from __future__ import annotations

from collections.abc import Iterator
from contextlib import contextmanager
from typing import Any

from sqlalchemy import String, event, inspect
from sqlalchemy.orm import Mapped, Session, mapped_column, sessionmaker, with_loader_criteria

TENANT_INFO_KEY = "starkpel.tenant_id"


class TenantScopeError(RuntimeError):
    """Tenant data was touched without the right tenant scope. This is a programming error."""


class TenantOwned:
    """Mixin of every table that holds data of one tenant."""

    tenant_id: Mapped[str] = mapped_column(String(64), nullable=False, index=True)


def bind_tenant(session: Session, tenant_id: str) -> None:
    """Give an unscoped session its tenant scope (once)."""
    current = session.info.get(TENANT_INFO_KEY)
    if current is not None and current != tenant_id:
        raise TenantScopeError("the session is already bound to another tenant")
    session.info[TENANT_INFO_KEY] = tenant_id


def current_tenant(session: Session) -> str | None:
    value = session.info.get(TENANT_INFO_KEY)
    return value if isinstance(value, str) else None


@contextmanager
def tenant_scope(session: Session, tenant_id: str) -> Iterator[None]:
    """Temporarily scope a session to ``tenant_id``. Used only by platform operations that must
    append to a tenant's audit chain (tenant creation and update)."""
    previous = session.info.get(TENANT_INFO_KEY)
    session.info[TENANT_INFO_KEY] = tenant_id
    try:
        yield
        session.flush()
    finally:
        if previous is None:
            session.info.pop(TENANT_INFO_KEY, None)
        else:
            session.info[TENANT_INFO_KEY] = previous


def _touches_tenant_data(mappers: Any) -> bool:
    return any(issubclass(mapper.class_, TenantOwned) for mapper in mappers)


def _guard_execute(state: Any) -> None:
    if not state.is_orm_statement or not _touches_tenant_data(state.all_mappers):
        return
    tenant_id = current_tenant(state.session)
    if tenant_id is None:
        raise TenantScopeError("tenant-owned data accessed from a session without tenant scope")
    if state.is_insert:
        raise TenantScopeError("bulk INSERT of tenant-owned rows is not allowed; use the unit of work")
    if state.is_column_load or state.is_relationship_load:
        return  # the criteria of the originating statement propagate to these loads
    if state.is_select or state.is_update or state.is_delete:
        state.statement = state.statement.options(
            with_loader_criteria(TenantOwned, lambda cls: cls.tenant_id == tenant_id, include_aliases=True)
        )


def _guard_flush(session: Session, _flush_context: Any, _instances: Any) -> None:
    tenant_id = current_tenant(session)
    for obj in list(session.new) + list(session.dirty) + list(session.deleted):
        if not isinstance(obj, TenantOwned):
            continue
        if tenant_id is None:
            raise TenantScopeError("tenant-owned row written from a session without tenant scope")
        if inspect(obj).attrs.tenant_id.history.deleted:
            raise TenantScopeError("tenant_id of a row cannot change")
        if obj.tenant_id != tenant_id:
            raise TenantScopeError("row of another tenant written in this session")


def install_tenant_guard(factory: sessionmaker[Session]) -> None:
    """Attach the guards to every session created by ``factory``."""
    event.listen(factory, "do_orm_execute", _guard_execute)
    event.listen(factory, "before_flush", _guard_flush)
