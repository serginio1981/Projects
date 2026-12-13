"""Per-request contexts handed to services: the session, the verified caller and its scope."""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime

from sqlalchemy.orm import Session

from .audit import service as audit
from .container import Container
from .security.principal import Principal
from .tenancy.repository import TenantRepository


@dataclass
class TenantContext:
    """A unit of work bound to the tenant of the token (people of the tenant, or one of its devices)."""

    session: Session
    tenant_id: str
    principal: Principal
    container: Container
    request_id: str | None = None
    repo: TenantRepository = field(init=False)

    def __post_init__(self) -> None:
        self.repo = TenantRepository(self.session, self.tenant_id)

    def now(self) -> datetime:
        return self.container.clock.now()

    @property
    def actor(self) -> audit.Actor:
        return audit.Actor(self.principal.kind, self.principal.subject, tuple(sorted(self.principal.roles)))

    def audit(self, action: str, resource_type: str | None, resource_id: str | None, *,
              outcome: str = "success", code: str | None = None) -> None:
        audit.append(self.session, self.tenant_id, actor=self.actor, action=action, resource_type=resource_type,
                     resource_id=resource_id, outcome=outcome, at=self.now(), code=code,
                     request_id=self.request_id)


@dataclass
class PlatformContext:
    """A unit of work of a ``platform_admin``: no tenant scope (tenant data is unreachable)."""

    session: Session
    principal: Principal
    container: Container
    request_id: str | None = None

    def now(self) -> datetime:
        return self.container.clock.now()

    @property
    def actor(self) -> audit.Actor:
        return audit.Actor("user", self.principal.subject, tuple(sorted(self.principal.roles)))
