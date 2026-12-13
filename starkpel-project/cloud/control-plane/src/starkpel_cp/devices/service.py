"""Device registry, enrollment (UC-20), device access tokens and revocation (UC-29).

Enrollment token: ``spe1.<tenant_id>.<token_id>.<secret>``. The tenant part only scopes the
lookup; the token is accepted when a row with that ``token_id`` exists in that tenant, its secret
hashes to the stored SHA-256 (constant-time comparison), it is ``active`` and not expired. Every
refusal answers the same 401, so a token of another tenant is indistinguishable from an unknown one.

Device access token (``docs/08-iot-dispositivo-y-flota.md`` section 2.3): the device signs a short
JWT assertion with the key of its certificate (header ``x5t#S256`` = SHA-256 of the certificate;
claims ``iss`` = ``sub`` = device id, ``tenant_id``, ``aud``, ``iat``, ``exp``, ``jti``) and
exchanges it at ``POST /api/v1/device/token`` for an ``EdDSA`` access token signed by the control
plane (key ``platform/device-token`` of the key provider), with role ``device``.
"""

from __future__ import annotations

import base64
import hashlib
import hmac
import logging
import re
import secrets
import time
import uuid
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta
from typing import Any

import jwt
from cryptography import x509
from sqlalchemy import delete, select
from sqlalchemy.exc import IntegrityError
from sqlalchemy.orm import Session

from ..audit import service as audit
from ..container import Container
from ..context import TenantContext
from ..errors import ApiProblem, conflict, not_found, unauthorized
from ..keys.models import SigningKey
from ..keys.provider import KeyProvider, KeyRefs
from ..security.principal import Principal
from ..security.roles import DEVICE
from ..tenancy.models import Tenant
from ..tenancy.repository import TenantRepository
from ..tenancy.scope import bind_tenant
from . import pki
from .models import Device, DeviceAssertion, DeviceCA, DeviceCertificate, EnrollmentToken
from .schemas import (
    CertificateOut,
    DeviceCreate,
    DeviceOut,
    EnrollResponse,
    MqttInfo,
    PresenceOut,
    TokenEndpointInfo,
    TrustedKeyOut,
)

log = logging.getLogger("starkpel_cp.devices")

TOKEN_PREFIX = "spe1"  # noqa: S105 - format prefix, not a secret
_TOKEN_PATTERN = re.compile(r"^spe1\.([A-Za-z0-9][A-Za-z0-9_-]{0,63})\.([0-9a-f]{32})\.([A-Za-z0-9_-]{43})\Z")
_TOPIC_ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_-]{0,63}\Z")
TOKEN_ENDPOINT = "/api/v1/device/token"  # noqa: S105 - a path


def require_keys(container: Container) -> KeyProvider:
    if container.keys is None:
        raise ApiProblem(503, "key_provider_unavailable", "Service Unavailable",
                         "no key provider is configured (STARKPEL_CP_KEY_PROVIDER_LOCAL_DIR)")
    return container.keys


# --- registry -----------------------------------------------------------------------------------


def get_device(repo: TenantRepository, device_id: str) -> Device:
    device = repo.one_or_none(Device, Device.device_id == device_id)
    if device is None:
        raise not_found("device")
    return device


def register(ctx: TenantContext, data: DeviceCreate) -> Device:
    from ..shadow import service as shadow

    device_id = data.device_id or str(uuid.uuid4())
    if ctx.repo.one_or_none(Device, Device.device_id == device_id) is not None:
        raise conflict("device_exists", "a device with this id exists in the tenant (ids are never reused)")
    now = ctx.now()
    device = ctx.repo.add(Device(device_id=device_id, display_name=data.display_name, status="registered",
                                 created_at=now, created_by=ctx.principal.subject))
    ctx.session.flush()
    shadow.create_shadow(ctx, device_id)
    shadow.publish_desired(ctx, device_id)
    ctx.audit("device.register", "device", device_id)
    return device


def page(repo: TenantRepository, after: int | None, limit: int) -> tuple[list[Device], int | None]:
    rows, next_after = repo.page(Device, after=after, limit=limit, id_column=Device.id)
    return list(rows), next_after


def device_out(repo: TenantRepository, device: Device) -> DeviceOut:
    from ..telemetry.models import DeviceHealth

    cert = repo.all(DeviceCertificate, DeviceCertificate.device_id == device.device_id,
                    DeviceCertificate.status == "active", order_by=DeviceCertificate.id.desc())
    health = repo.one_or_none(DeviceHealth, DeviceHealth.device_id == device.device_id)
    presence = None
    if health is not None and health.presence_status is not None and health.presence_since is not None:
        presence = PresenceOut(status=health.presence_status, reason=health.presence_reason or "",
                               since=health.presence_since, connected_at=health.presence_connected_at)
    return DeviceOut(
        device_id=device.device_id, display_name=device.display_name, status=device.status,  # type: ignore[arg-type]
        created_at=device.created_at, enrolled_at=device.enrolled_at, revoked_at=device.revoked_at,
        certificate=None if not cert else CertificateOut(
            serial_hex=cert[0].serial_hex, fingerprint_sha256=cert[0].fingerprint_sha256,
            key_algorithm=cert[0].key_algorithm, not_before=cert[0].not_before, not_after=cert[0].not_after),
        presence=presence, row_version=device.row_version)


# --- enrollment tokens --------------------------------------------------------------------------


def create_enrollment_token(ctx: TenantContext, device: Device, ttl_s: int | None) -> tuple[str, EnrollmentToken]:
    if device.status == "revoked":
        raise conflict("device_revoked", "a revoked device cannot be enrolled again; register a new device")
    token_id = secrets.token_hex(16)
    secret = secrets.token_urlsafe(32)
    now = ctx.now()
    ttl = ttl_s if ttl_s is not None else ctx.container.settings.enrollment_token_ttl_s
    row = ctx.repo.add(EnrollmentToken(
        token_id=token_id, device_id=device.device_id, secret_sha256=hashlib.sha256(secret.encode()).hexdigest(),
        status="active", expires_at=now + timedelta(seconds=ttl), created_at=now, created_by=ctx.principal.subject))
    ctx.audit("device.enrollment_token", "device", device.device_id)
    return f"{TOKEN_PREFIX}.{ctx.tenant_id}.{token_id}.{secret}", row


# --- enrollment ---------------------------------------------------------------------------------


def _tenant_active(session: Session, tenant_id: str) -> bool:
    return session.scalars(select(Tenant.id).where(Tenant.tenant_id == tenant_id,
                                                   Tenant.status == "active")).first() is not None


def audit_in_new_transaction(container: Container, tenant_id: str, actor_id: str, action: str,
                             resource_id: str | None, code: str, request_id: str | None, *,
                             resource_type: str = "device") -> None:
    """Audit a refusal whose own transaction is rolled back (enrollment, token exchange)."""
    try:
        with container.session_factory() as session:
            bind_tenant(session, tenant_id)
            audit.append(session, tenant_id, actor=audit.Actor("device", actor_id, (DEVICE,)), action=action,
                         resource_type=resource_type, resource_id=resource_id, outcome="rejected",
                         at=container.clock.now(), code=code, request_id=request_id)
            session.commit()
    except Exception:  # the refusal is answered anyway; the failure to audit it is logged
        log.exception("could not audit a refused %s (request_id=%s)", action, request_id)


@dataclass
class EnrollOutcome:
    response: EnrollResponse
    device: Device


def _refuse_enrollment(container: Container, tenant_id: str | None, actor: str, device_id: str | None,
                       code: str, request_id: str | None) -> ApiProblem:
    if tenant_id is not None:
        audit_in_new_transaction(container, tenant_id, actor, "device.enroll", device_id, code, request_id)
    return unauthorized("invalid_enrollment_token", "the enrollment token is unknown, used or expired")


def enroll(session: Session, container: Container, token_text: str, csr_pem: str,
           request_id: str | None) -> EnrollOutcome:
    """Exchange a one-time token and a CSR for a client certificate (UC-20). A refused CSR does not
    consume the token: nothing of this transaction is committed."""
    match = _TOKEN_PATTERN.match(token_text)
    if match is None:
        raise unauthorized("invalid_enrollment_token", "the enrollment token is unknown, used or expired")
    tenant_id, token_id, secret = match.groups()
    if not _tenant_active(session, tenant_id):
        raise unauthorized("invalid_enrollment_token", "the enrollment token is unknown, used or expired")
    bind_tenant(session, tenant_id)
    repo = TenantRepository(session, tenant_id)
    now = container.clock.now()
    token = repo.one_or_none(EnrollmentToken, EnrollmentToken.token_id == token_id)
    actor = f"enrollment:{token_id}"
    if token is None or not hmac.compare_digest(token.secret_sha256, hashlib.sha256(secret.encode()).hexdigest()):
        raise _refuse_enrollment(container, tenant_id, actor, None, "enrollment_token_unknown", request_id)
    if token.status != "active":
        raise _refuse_enrollment(container, tenant_id, actor, token.device_id, "enrollment_token_used", request_id)
    if token.expires_at <= now:
        raise _refuse_enrollment(container, tenant_id, actor, token.device_id, "enrollment_token_expired",
                                 request_id)
    device = repo.one_or_none(Device, Device.device_id == token.device_id)
    if device is None or device.status == "revoked":
        raise _refuse_enrollment(container, tenant_id, actor, token.device_id, "device_revoked", request_id)
    keys = require_keys(container)
    try:
        checked = pki.check_csr(csr_pem, tenant_id, device.device_id)
    except ApiProblem as problem:
        audit_in_new_transaction(container, tenant_id, actor, "device.enroll", device.device_id, problem.code,
                                 request_id)
        raise
    principal = Principal("device", device.device_id, tenant_id, frozenset({DEVICE}), "enrollment-token")
    ctx = TenantContext(session, tenant_id, principal, container, request_id)
    ca_row, ca_cert = ensure_tenant_ca(ctx, keys)
    cert = pki.issue_device_certificate(keys, ca_row.key_ref, ca_cert, tenant_id, device.device_id,
                                        checked.public_key, now, container.settings.device_certificate_validity_days)
    for previous in repo.all(DeviceCertificate, DeviceCertificate.device_id == device.device_id,
                             DeviceCertificate.status == "active"):
        previous.status = "revoked"  # a repeated enrollment leaves the earlier certificate revoked (UC-20, 6a)
        previous.revoked_at = now
    repo.add(DeviceCertificate(
        device_id=device.device_id, serial_hex=format(cert.serial_number, "x"),
        fingerprint_sha256=pki.fingerprint(cert),
        key_algorithm=checked.algorithm, certificate_pem=pki.pem(cert), not_before=cert.not_valid_before_utc,
        not_after=cert.not_valid_after_utc, status="active", issued_at=now))
    token.status = "used"
    token.used_at = now
    device.status = "active"
    device.enrolled_at = now
    ctx.audit("device.enroll", "device", device.device_id)
    response = EnrollResponse(
        tenant_id=tenant_id, device_id=device.device_id, certificate_pem=pki.pem(cert),
        ca_certificates_pem=[ca_row.certificate_pem], trust_store=trust_store(ctx, keys),
        mqtt=MqttInfo(client_id=device.device_id, topic_prefix=f"starkpel/v1/{tenant_id}/devices/{device.device_id}"),
        device_token=TokenEndpointInfo(
            path=TOKEN_ENDPOINT, assertion_audience=container.settings.device_assertion_audience,
            assertion_max_lifetime_s=container.settings.device_assertion_max_lifetime_s))
    return EnrollOutcome(response, device)


def ensure_tenant_ca(ctx: TenantContext, keys: KeyProvider) -> tuple[DeviceCA, x509.Certificate]:
    row = ctx.repo.one_or_none(DeviceCA)
    if row is None:
        ref = KeyRefs.device_ca(ctx.tenant_id)
        cert = pki.build_ca_certificate(keys, ref, ctx.tenant_id, ctx.now(),
                                        ctx.container.settings.device_ca_validity_days)
        row = ctx.repo.add(DeviceCA(key_ref=ref, certificate_pem=pki.pem(cert),
                                    fingerprint_sha256=pki.fingerprint(cert), created_at=ctx.now(),
                                    not_after=cert.not_valid_after_utc))
        ctx.session.flush()
        return row, cert
    return row, x509.load_pem_x509_certificate(row.certificate_pem.encode("ascii"))


def trust_store(ctx: TenantContext, keys: KeyProvider) -> list[TrustedKeyOut]:
    """Public keys the device trusts, with their usages: the tenant's active bundle keys, the
    tenant's ticket key and the platform OTA key (``signed-documents.md`` section 4)."""
    from ..ota.service import ota_key
    from ..tickets.service import ensure_ticket_key

    out = [TrustedKeyOut(key_id=k.key_id, algorithm="ed25519", public_key_hex=k.public_key_hex, usages=["bundle"])
           for k in ctx.repo.all(SigningKey, SigningKey.status == "active", order_by=SigningKey.id)]
    ticket_key = ensure_ticket_key(ctx, keys)
    out.append(TrustedKeyOut(key_id=ticket_key.key_id, algorithm="ed25519", public_key_hex=ticket_key.public_key_hex,
                             usages=["ticket"]))
    ota_key_id, ota_public = ota_key(keys)
    out.append(TrustedKeyOut(key_id=ota_key_id, algorithm="ed25519", public_key_hex=ota_public.hex(), usages=["ota"]))
    return out


# --- device access tokens -----------------------------------------------------------------------


def device_token_kid(keys: KeyProvider) -> str:
    return "cp-device-" + hashlib.sha256(keys.ed25519_public_bytes(KeyRefs.DEVICE_TOKEN)).hexdigest()[:16]


def device_token_jwks(keys: KeyProvider) -> dict[str, Any]:
    """JWKS of the access-token key, for the verifier of the API (and for operators)."""
    keys.ensure_key(KeyRefs.DEVICE_TOKEN, "ed25519")
    public = keys.ed25519_public_bytes(KeyRefs.DEVICE_TOKEN)
    x = base64.urlsafe_b64encode(public).rstrip(b"=").decode("ascii")
    return {"keys": [{"kty": "OKP", "crv": "Ed25519", "x": x, "kid": device_token_kid(keys), "alg": "EdDSA",
                      "use": "sig"}]}


def _refuse_assertion(container: Container, tenant_id: str | None, device_id: str | None, code: str,
                      request_id: str | None) -> ApiProblem:
    if tenant_id is not None and device_id is not None:
        audit_in_new_transaction(container, tenant_id, device_id, "device.token", device_id, code, request_id)
    return unauthorized("invalid_assertion", "the device assertion is not acceptable")


def exchange_assertion(session: Session, container: Container, assertion: str,
                       request_id: str | None) -> tuple[str, int]:
    """Verify a proof-of-possession assertion and mint a device access token."""
    keys = require_keys(container)
    settings = container.settings
    try:
        header = jwt.get_unverified_header(assertion)
        unverified = jwt.decode(assertion, options={"verify_signature": False})
    except jwt.PyJWTError as exc:
        raise unauthorized("invalid_assertion", "the device assertion is not acceptable") from exc
    tenant_id, device_id = unverified.get("tenant_id"), unverified.get("sub")
    if not (isinstance(tenant_id, str) and _TOPIC_ID.match(tenant_id) and isinstance(device_id, str)
            and _TOPIC_ID.match(device_id)) or not _tenant_active(session, tenant_id):
        raise unauthorized("invalid_assertion", "the device assertion is not acceptable")
    bind_tenant(session, tenant_id)
    repo = TenantRepository(session, tenant_id)
    now = container.clock.now()
    thumb = header.get("x5t#S256")
    try:
        fp = base64.urlsafe_b64decode(thumb + "=" * (-len(thumb) % 4)).hex() if isinstance(thumb, str) else ""
    except ValueError:
        fp = ""
    cert_row = repo.one_or_none(DeviceCertificate, DeviceCertificate.fingerprint_sha256 == fp,
                                DeviceCertificate.device_id == device_id) if len(fp) == 64 else None
    device = repo.one_or_none(Device, Device.device_id == device_id)
    if device is None or device.status != "active":
        raise _refuse_assertion(container, tenant_id, device_id if device else None, "device_inactive", request_id)
    if cert_row is None or cert_row.status != "active" or cert_row.not_after <= now:
        raise _refuse_assertion(container, tenant_id, device_id, "certificate_not_active", request_id)
    public_key = x509.load_pem_x509_certificate(cert_row.certificate_pem.encode("ascii")).public_key()
    algorithm = pki.jws_algorithm(public_key)
    if header.get("alg") != algorithm:
        raise _refuse_assertion(container, tenant_id, device_id, "assertion_algorithm", request_id)
    try:
        claims = jwt.decode(assertion, key=public_key, algorithms=[algorithm],  # type: ignore[arg-type]
                            audience=settings.device_assertion_audience, issuer=device_id,
                            leeway=settings.jwt_leeway_s, options={"require": ["exp", "iat", "iss", "aud", "sub",
                                                                               "jti"]})
    except jwt.PyJWTError:
        raise _refuse_assertion(container, tenant_id, device_id, "assertion_invalid", request_id) from None
    lifetime = claims["exp"] - claims["iat"] if all(isinstance(claims[c], int) for c in ("exp", "iat")) else -1
    jti = claims["jti"]
    if not 0 < lifetime <= settings.device_assertion_max_lifetime_s or not isinstance(jti, str) or not 8 <= len(
            jti) <= 128 or claims.get("tenant_id") != tenant_id:
        raise _refuse_assertion(container, tenant_id, device_id, "assertion_invalid", request_id)
    # every refusal comes before the first write: a refusal is audited in a transaction of its own,
    # which must not wait on a write lock held by this one
    if repo.one_or_none(DeviceAssertion, DeviceAssertion.device_id == device_id, DeviceAssertion.jti == jti):
        raise _refuse_assertion(container, tenant_id, device_id, "assertion_replayed", request_id)
    session.execute(delete(DeviceAssertion).where(DeviceAssertion.tenant_id == tenant_id,
                                                  DeviceAssertion.device_id == device_id,
                                                  DeviceAssertion.expires_at < now))
    repo.add(DeviceAssertion(device_id=device_id, jti=jti,
                             expires_at=datetime.fromtimestamp(claims["exp"] + settings.jwt_leeway_s, UTC)))
    try:
        session.flush()
    except IntegrityError:
        raise unauthorized("invalid_assertion", "the device assertion is not acceptable") from None
    # PyJWT (the verifier of the API) uses the system clock, so the token does too.
    issued = int(time.time())
    ttl = settings.device_access_token_ttl_s
    token = keys.sign_jwt_eddsa(KeyRefs.DEVICE_TOKEN, {
        "iss": settings.device_access_token_issuer, "aud": settings.device_access_token_audience,
        "sub": device_id, "tenant_id": tenant_id, "roles": [DEVICE], "iat": issued, "nbf": issued,
        "exp": issued + ttl, "jti": str(uuid.uuid4())}, device_token_kid(keys))
    principal = Principal("device", device_id, tenant_id, frozenset({DEVICE}), "device-assertion")
    TenantContext(session, tenant_id, principal, container, request_id).audit("device.token", "device", device_id)
    return token, ttl


# --- revocation ---------------------------------------------------------------------------------


def revoke(ctx: TenantContext, device: Device, reason: str) -> Device:
    """Revoke a device (UC-29): certificates, pending enrollment tokens, assignments and tickets end;
    a final ``desired`` without cases or tickets is queued; the bridge drops its messages."""
    from ..commands.service import cancel_for_device
    from ..outbox.service import supersede_device
    from ..shadow import service as shadow
    from ..shadow.models import CaseAssignment
    from ..telemetry.service import clear_device
    from ..tickets.models import Ticket

    if device.status == "revoked":
        raise conflict("device_revoked", "the device is already revoked")
    now = ctx.now()
    device.status = "revoked"
    device.revoked_at = now
    device.revoked_by = ctx.principal.subject
    device.revoke_reason = reason
    for cert in ctx.repo.all(DeviceCertificate, DeviceCertificate.device_id == device.device_id,
                             DeviceCertificate.status == "active"):
        cert.status = "revoked"
        cert.revoked_at = now
    for token in ctx.repo.all(EnrollmentToken, EnrollmentToken.device_id == device.device_id,
                              EnrollmentToken.status == "active"):
        token.status = "invalidated"
    for assignment in ctx.repo.all(CaseAssignment, CaseAssignment.device_id == device.device_id,
                                   CaseAssignment.active.is_(True)):
        assignment.active = False
        assignment.ended_at = now
        assignment.ended_by = ctx.principal.subject
        assignment.end_reason = "revoked"
    live = ctx.repo.all(Ticket, Ticket.device_id == device.device_id, Ticket.not_after > now)
    shadow.revoke_ticket_rows(ctx, list(live), "device_revoked")
    cancel_for_device(ctx, device.device_id)
    clear_device(ctx, device.device_id)
    supersede_device(ctx.session, ctx.tenant_id, device.device_id)
    ctx.session.flush()
    shadow.publish_desired(ctx, device.device_id)
    ctx.audit("device.revoke", "device", device.device_id)
    return device
