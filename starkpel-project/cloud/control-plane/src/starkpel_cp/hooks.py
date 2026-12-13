"""Extension points that part B of the control plane (devices, shadow, tickets, sessions) uses.

Each hook runs **inside the transaction** of the operation that triggers it, after the domain
change and before the commit: raising aborts the whole operation (``errors.ApiProblem`` for a
client-visible refusal). Hooks are registered on ``Container.hooks`` when the application is built.
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass, field
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from .bundles.models import Bundle
    from .cases.models import Case
    from .context import TenantContext

CaseHook = Callable[["TenantContext", "Case"], None]
BundleHook = Callable[["TenantContext", "Case", "Bundle"], None]
DeviceBundleAccess = Callable[["TenantContext", "Case", "Bundle"], bool]
DeviceCheck = Callable[["TenantContext"], None]


@dataclass
class Hooks:
    #: After a case moved to ``withdrawn`` (part B: drop it from desired shadows, revoke tickets).
    on_case_withdrawn: list[CaseHook] = field(default_factory=list)
    #: After a case moved to ``archived`` (part B: same as withdrawal when it was published).
    on_case_archived: list[CaseHook] = field(default_factory=list)
    #: Before a case is deleted (part B: refuse while tickets are valid or assignments exist).
    before_case_deleted: list[CaseHook] = field(default_factory=list)
    #: After a new bundle became the current one of a case.
    on_bundle_registered: list[BundleHook] = field(default_factory=list)
    #: Whether the calling device may download a bundle. ``None`` uses the interim rule of part A:
    #: the bundle is the clinically approved, current bundle of a ``published`` case of the device's
    #: tenant. Part B must replace it with "assigned to this device".
    device_bundle_access: DeviceBundleAccess | None = None
    #: Checks on the calling device before any device endpoint (part B: the device exists and is
    #: ``active``). Raise ``errors.ApiProblem`` to refuse.
    device_checks: list[DeviceCheck] = field(default_factory=list)
