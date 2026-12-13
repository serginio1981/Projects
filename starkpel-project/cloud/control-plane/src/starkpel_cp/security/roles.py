"""Roles of the control plane (brief, section 9.1; contract ``common#/$defs/role``)."""

from __future__ import annotations

SURGEON = "surgeon"
IMAGING_SPECIALIST = "imaging_specialist"
CASE_ENGINEER = "case_engineer"
TENANT_ADMIN = "tenant_admin"
DEVICE = "device"
PLATFORM_ADMIN = "platform_admin"

#: Roles of people inside one tenant.
TENANT_ROLES: frozenset[str] = frozenset({SURGEON, IMAGING_SPECIALIST, CASE_ENGINEER, TENANT_ADMIN})
#: Every role the control plane knows. Any other role in a token is ignored.
ALL_ROLES: frozenset[str] = TENANT_ROLES | {DEVICE, PLATFORM_ADMIN}
#: Roles an identity provider of people may grant (``device`` comes only from device tokens).
PERSON_ROLES: frozenset[str] = TENANT_ROLES | {PLATFORM_ADMIN}
