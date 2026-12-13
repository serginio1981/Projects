"""Repository bound to one tenant: the only way services read and write tenant data."""

from __future__ import annotations

from collections.abc import Sequence
from typing import Any, TypeVar

from sqlalchemy import ColumnElement, Select, select
from sqlalchemy.orm import Session

from .scope import TenantOwned, TenantScopeError, current_tenant

M = TypeVar("M", bound=TenantOwned)


class TenantRepository:
    """Queries always carry ``tenant_id = <tenant of the token>``; new rows get that tenant."""

    def __init__(self, session: Session, tenant_id: str) -> None:
        if current_tenant(session) != tenant_id:
            raise TenantScopeError("repository and session are bound to different tenants")
        self.session = session
        self.tenant_id = tenant_id

    def select(self, model: type[M], *criteria: ColumnElement[bool]) -> Select[tuple[M]]:
        return select(model).where(model.tenant_id == self.tenant_id, *criteria)

    def one_or_none(self, model: type[M], *criteria: ColumnElement[bool]) -> M | None:
        return self.session.scalars(self.select(model, *criteria)).one_or_none()

    def all(self, model: type[M], *criteria: ColumnElement[bool], order_by: Any = None) -> Sequence[M]:
        stmt = self.select(model, *criteria)
        if order_by is not None:
            stmt = stmt.order_by(order_by)
        return self.session.scalars(stmt).all()

    def page(
        self, model: type[M], *criteria: ColumnElement[bool], after: int | None, limit: int, id_column: Any
    ) -> tuple[Sequence[M], int | None]:
        """Keyset pagination on an increasing integer column. Returns items and the next ``after``."""
        stmt = self.select(model, *criteria)
        if after is not None:
            stmt = stmt.where(id_column > after)
        rows = self.session.scalars(stmt.order_by(id_column).limit(limit + 1)).all()
        if len(rows) > limit:
            rows = rows[:limit]
            return rows, getattr(rows[-1], id_column.key)
        return rows, None

    def add(self, obj: M) -> M:
        obj.tenant_id = self.tenant_id
        self.session.add(obj)
        return obj
