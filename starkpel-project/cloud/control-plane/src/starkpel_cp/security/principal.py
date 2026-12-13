"""The authenticated caller."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal


@dataclass(frozen=True)
class Principal:
    """Identity taken from a verified token. ``subject`` is an opaque user id or a device id."""

    kind: Literal["user", "device"]
    subject: str
    tenant_id: str | None
    roles: frozenset[str]
    issuer: str

    def has_any(self, roles: frozenset[str]) -> bool:
        return bool(self.roles & roles)

    @property
    def roles_text(self) -> str:
        return ",".join(sorted(self.roles))
