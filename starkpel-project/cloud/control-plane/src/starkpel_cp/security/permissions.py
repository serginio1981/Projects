"""Permission matrix: the single declaration of who may call each endpoint.

Every route of the application must have exactly one entry here (keyed by method and path
template); a route without an entry is refused at request time (fail closed) and a test walks all
registered routes to prove there is none. The matrix follows ``docs/09-nube.md``, section 3; the
rows of quality control, clinical approval and withdrawal are binding there, the rest are this
component's decision.

Scopes:
- ``public``: no bearer token: health probes, and the two device bootstrap calls (enrollment,
  authenticated by the one-time enrollment token; token exchange, authenticated by an assertion
  signed with the key of the device certificate).
- ``platform``: a person with ``platform_admin``; never reads clinical data of any tenant.
- ``tenant``: a person of the token's tenant holding one of ``roles``.
- ``device``: a table (device token) of the token's tenant.

``action``/``resource``/``resource_param`` describe the operation for the audit log; a failed call
of a tenant-scoped endpoint is audited with them (EC-3: role denials are audited).
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal

from .roles import CASE_ENGINEER as CE
from .roles import DEVICE as DV
from .roles import IMAGING_SPECIALIST as IS
from .roles import PLATFORM_ADMIN as PA
from .roles import SURGEON as SU
from .roles import TENANT_ADMIN as TA

Scope = Literal["public", "platform", "tenant", "device"]


@dataclass(frozen=True)
class Rule:
    scope: Scope
    roles: frozenset[str]
    action: str | None = None
    resource: str | None = None
    resource_param: str | None = None


def _r(scope: Scope, roles: set[str], action: str | None = None, resource: str | None = None,
       param: str | None = None) -> Rule:
    return Rule(scope, frozenset(roles), action, resource, param)


ANY_TENANT = {SU, IS, CE, TA}
PREPARERS = {CE, IS}

V1 = "/api/v1"
CASE = V1 + "/cases/{case_id}"
BUNDLE = V1 + "/bundles/{manifest_sha256}"
DEVICE_BUNDLE = V1 + "/device/bundles/{manifest_sha256}"
DEVICE = V1 + "/devices/{device_id}"
SESSION = V1 + "/sessions/{session_id}"
FLEET_READERS = {TA, CE}
SESSION_READERS = {SU, CE, TA}

PERMISSIONS: dict[tuple[str, str], Rule] = {
    # --- health -----------------------------------------------------------------------------
    ("GET", "/healthz"): _r("public", set()),
    ("GET", "/readyz"): _r("public", set()),
    # --- tenants (platform) -----------------------------------------------------------------
    ("POST", V1 + "/tenants"): _r("platform", {PA}, "tenant.create", "tenant"),
    ("GET", V1 + "/tenants"): _r("platform", {PA}),
    ("GET", V1 + "/tenants/{tenant_id}"): _r("platform", {PA}),
    ("PATCH", V1 + "/tenants/{tenant_id}"): _r("platform", {PA}, "tenant.update", "tenant", "tenant_id"),
    # --- own tenant -------------------------------------------------------------------------
    ("GET", V1 + "/tenant"): _r("tenant", ANY_TENANT, "tenant.read", "tenant"),
    ("PATCH", V1 + "/tenant/policy"): _r("tenant", {TA}, "tenant.policy_update", "tenant"),
    # --- signing keys -----------------------------------------------------------------------
    ("GET", V1 + "/signing-keys"): _r("tenant", ANY_TENANT, "signing_key.list", "signing_key"),
    ("POST", V1 + "/signing-keys"): _r("tenant", {TA}, "signing_key.register", "signing_key"),
    ("GET", V1 + "/signing-keys/{key_id}"): _r("tenant", ANY_TENANT, "signing_key.read", "signing_key", "key_id"),
    ("POST", V1 + "/signing-keys/{key_id}/revoke"): _r(
        "tenant", {TA}, "signing_key.revoke", "signing_key", "key_id"),
    # --- cases ------------------------------------------------------------------------------
    ("POST", V1 + "/cases"): _r("tenant", PREPARERS, "case.create", "case"),
    ("GET", V1 + "/cases"): _r("tenant", ANY_TENANT, "case.list", "case"),
    ("GET", CASE): _r("tenant", ANY_TENANT, "case.read", "case", "case_id"),
    ("PATCH", CASE): _r("tenant", PREPARERS, "case.update", "case", "case_id"),
    ("DELETE", CASE): _r("tenant", {TA}, "case.delete", "case", "case_id"),
    ("POST", CASE + "/source"): _r("tenant", PREPARERS, "case.register_source", "case", "case_id"),
    ("GET", CASE + "/transitions"): _r("tenant", ANY_TENANT, "case.read_transitions", "case", "case_id"),
    ("POST", CASE + "/qc-reviews"): _r("tenant", {IS, CE}, "case.qc_review", "case", "case_id"),
    ("GET", CASE + "/qc-reviews"): _r("tenant", ANY_TENANT, "case.read_qc_reviews", "case", "case_id"),
    ("POST", CASE + "/approvals"): _r("tenant", {SU}, "case.approval", "case", "case_id"),
    ("GET", CASE + "/approvals"): _r("tenant", ANY_TENANT, "case.read_approvals", "case", "case_id"),
    ("POST", CASE + "/withdraw"): _r("tenant", {SU, TA}, "case.withdraw", "case", "case_id"),
    ("POST", CASE + "/archive"): _r("tenant", {TA}, "case.archive", "case", "case_id"),
    # --- bundles ----------------------------------------------------------------------------
    ("POST", CASE + "/bundles"): _r("tenant", PREPARERS, "bundle.upload", "case", "case_id"),
    ("GET", CASE + "/bundles"): _r("tenant", ANY_TENANT, "bundle.list", "case", "case_id"),
    ("GET", BUNDLE): _r("tenant", ANY_TENANT, "bundle.read", "bundle", "manifest_sha256"),
    ("GET", BUNDLE + "/manifest.json"): _r("tenant", ANY_TENANT, "bundle.download", "bundle", "manifest_sha256"),
    ("GET", BUNDLE + "/manifest.sig"): _r("tenant", ANY_TENANT, "bundle.download", "bundle", "manifest_sha256"),
    ("GET", BUNDLE + "/blobs/{blob_file}"): _r(
        "tenant", ANY_TENANT, "bundle.download", "bundle", "manifest_sha256"),
    # --- device API -------------------------------------------------------------------------
    ("GET", DEVICE_BUNDLE + "/manifest.json"): _r("device", {DV}, "bundle.device_download", "bundle",
                                                  "manifest_sha256"),
    ("GET", DEVICE_BUNDLE + "/manifest.sig"): _r("device", {DV}, "bundle.device_download", "bundle",
                                                 "manifest_sha256"),
    ("GET", DEVICE_BUNDLE + "/blobs/{blob_file}"): _r("device", {DV}, "bundle.device_download", "bundle",
                                                      "manifest_sha256"),
    ("PUT", V1 + "/device/sessions/{session_id}/log"): _r("device", {DV}, "session.upload", "session",
                                                          "session_id"),
    ("POST", V1 + "/device/enroll"): _r("public", set()),  # authenticated by the one-time enrollment token
    ("POST", V1 + "/device/token"): _r("public", set()),  # authenticated by the proof-of-possession assertion
    # --- devices, shadow, assignments, commands (part B) -------------------------------------
    ("POST", V1 + "/devices"): _r("tenant", {TA}, "device.register", "device"),
    ("GET", V1 + "/devices"): _r("tenant", FLEET_READERS, "device.list", "device"),
    ("GET", DEVICE): _r("tenant", FLEET_READERS, "device.read", "device", "device_id"),
    ("POST", DEVICE + "/enrollment-tokens"): _r("tenant", {TA}, "device.enrollment_token", "device", "device_id"),
    ("POST", DEVICE + "/revoke"): _r("tenant", {TA}, "device.revoke", "device", "device_id"),
    ("GET", DEVICE + "/shadow"): _r("tenant", FLEET_READERS, "device.read_shadow", "device", "device_id"),
    ("PATCH", DEVICE + "/shadow/desired"): _r("tenant", {TA}, "device.shadow_update", "device", "device_id"),
    ("GET", DEVICE + "/cases"): _r("tenant", FLEET_READERS, "device.list_cases", "device", "device_id"),
    ("POST", DEVICE + "/cases"): _r("tenant", {CE, TA}, "device.assign_case", "device", "device_id"),
    ("DELETE", DEVICE + "/cases/{case_id}"): _r("tenant", {CE, TA}, "device.unassign_case", "device", "device_id"),
    ("POST", DEVICE + "/commands"): _r("tenant", {TA}, "device.command", "device", "device_id"),
    ("GET", DEVICE + "/commands"): _r("tenant", FLEET_READERS, "device.list_commands", "device", "device_id"),
    ("GET", DEVICE + "/commands/{cmd_id}"): _r("tenant", FLEET_READERS, "device.read_command", "command",
                                               "cmd_id"),
    ("GET", DEVICE + "/telemetry/metrics"): _r("tenant", FLEET_READERS, "telemetry.read", "device", "device_id"),
    ("GET", DEVICE + "/telemetry/latency"): _r("tenant", FLEET_READERS, "telemetry.read", "device", "device_id"),
    ("GET", DEVICE + "/events"): _r("tenant", FLEET_READERS, "telemetry.read_events", "device", "device_id"),
    ("GET", V1 + "/alerts"): _r("tenant", FLEET_READERS, "alert.list", "alert"),
    # --- tickets, sessions, OTA (part B) -----------------------------------------------------
    ("POST", V1 + "/tickets"): _r("tenant", {CE, TA}, "ticket.issue", "ticket"),
    ("GET", V1 + "/tickets"): _r("tenant", {CE, TA, SU}, "ticket.list", "ticket"),
    ("GET", V1 + "/tickets/{ticket_id}"): _r("tenant", {CE, TA, SU}, "ticket.read", "ticket", "ticket_id"),
    ("POST", V1 + "/tickets/{ticket_id}/revoke"): _r("tenant", {CE, TA}, "ticket.revoke", "ticket", "ticket_id"),
    ("GET", V1 + "/sessions"): _r("tenant", SESSION_READERS, "session.list", "session"),
    ("GET", SESSION): _r("tenant", SESSION_READERS, "session.read", "session", "session_id"),
    ("GET", SESSION + "/plan-summary"): _r("tenant", SESSION_READERS, "session.read_summary", "session",
                                           "session_id"),
    ("GET", SESSION + "/log"): _r("tenant", SESSION_READERS, "session.download", "session", "session_id"),
    ("POST", V1 + "/ota-releases"): _r("platform", {PA}, "ota.register", "ota_release"),
    ("GET", V1 + "/ota-releases"): _r("tenant", {TA}, "ota.list", "ota_release"),
    # --- audit and retention ----------------------------------------------------------------
    ("GET", V1 + "/audit/events"): _r("tenant", {TA}, "audit.list", "audit"),
    ("GET", V1 + "/audit/verify"): _r("tenant", {TA}, "audit.verify", "audit"),
    ("GET", V1 + "/deletions"): _r("tenant", {TA}, "deletion.list", "deletion"),
}


def rule_for(method: str, path_template: str) -> Rule | None:
    """The rule of a route, or None (callers must refuse the request)."""
    if method == "HEAD":
        method = "GET"
    return PERMISSIONS.get((method, path_template))
