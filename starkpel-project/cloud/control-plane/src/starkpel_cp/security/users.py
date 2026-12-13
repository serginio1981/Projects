"""Minimal directory of users (``UserRef``): opaque ids seen with a valid token, never names.

Used by part B to check that the users of a rehearsal ticket belong to the tenant and to resolve
ids in the audit log. A person must have presented a valid token once to be referenced.
"""

from __future__ import annotations

from datetime import datetime, timedelta

from sqlalchemy import String, UniqueConstraint
from sqlalchemy.exc import IntegrityError
from sqlalchemy.orm import Mapped, Session, mapped_column, sessionmaker

from ..db import Base, PkType, UTCDateTime
from ..tenancy.repository import TenantRepository
from ..tenancy.scope import TenantOwned, bind_tenant
from .principal import Principal


class UserRef(TenantOwned, Base):
    __tablename__ = "user_refs"
    __table_args__ = (UniqueConstraint("tenant_id", "user_id"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    user_id: Mapped[str] = mapped_column(String(128), nullable=False)
    roles: Mapped[str] = mapped_column(String(200), nullable=False)
    first_seen_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)
    last_seen_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)


def touch_user(factory: sessionmaker[Session], principal: Principal, now: datetime, refresh_s: int) -> None:
    """Record (or refresh) the reference of a person of a tenant, in its own short transaction."""
    if principal.kind != "user" or principal.tenant_id is None:
        return
    with factory() as session:
        bind_tenant(session, principal.tenant_id)
        repo = TenantRepository(session, principal.tenant_id)
        ref = repo.one_or_none(UserRef, UserRef.user_id == principal.subject)
        if ref is None:
            repo.add(UserRef(user_id=principal.subject, roles=principal.roles_text, first_seen_at=now,
                             last_seen_at=now))
        elif ref.roles != principal.roles_text or now - ref.last_seen_at >= timedelta(seconds=refresh_s):
            ref.roles = principal.roles_text
            ref.last_seen_at = now
        else:
            return
        try:
            session.commit()
        except IntegrityError:
            session.rollback()  # a concurrent request inserted the same reference first


def known_user(repo: TenantRepository, user_id: str) -> UserRef | None:
    """The reference of ``user_id`` in the repository's tenant (extension point for part B)."""
    return repo.one_or_none(UserRef, UserRef.user_id == user_id)
