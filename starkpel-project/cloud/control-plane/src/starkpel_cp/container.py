"""Everything a request needs, built once per application (no module-level state)."""

from __future__ import annotations

from dataclasses import dataclass, field

from sqlalchemy import Engine
from sqlalchemy.orm import Session, sessionmaker

from .clock import Clock
from .config import Settings
from .contracts import ContractSchemas
from .hooks import Hooks
from .keys.provider import KeyProvider
from .security.jwt import JwtVerifier
from .storage.base import ObjectStore


@dataclass
class Container:
    settings: Settings
    engine: Engine
    session_factory: sessionmaker[Session]
    verifier: JwtVerifier
    schemas: ContractSchemas
    storage: ObjectStore
    clock: Clock
    hooks: Hooks = field(default_factory=Hooks)
    #: Custody of the control plane's own private keys (part B); None when not configured.
    keys: KeyProvider | None = None
