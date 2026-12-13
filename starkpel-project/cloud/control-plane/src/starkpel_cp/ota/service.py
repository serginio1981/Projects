"""OTA releases (``contracts/specs/signed-documents.md`` section 7; ``mqtt-topics.md`` section 10).

A ``platform_admin`` registers a release; the control plane composes the ``ota-manifest`` document,
serialises it once (compact JSON) and signs those bytes with the platform OTA key held by the key
provider. Tenants reference a release by version in ``desired.software.target_version`` and start
it with the ``start_ota`` command, whose ``manifest`` parameter is the stored signed envelope.
"""

from __future__ import annotations

import hashlib
import json
import uuid
from collections.abc import Sequence
from typing import Any

from sqlalchemy import select
from sqlalchemy.orm import Session

from ..audit import service as audit
from ..clock import rfc3339
from ..context import PlatformContext
from ..crypto import b64url_encode
from ..errors import conflict, not_found, unprocessable
from ..keys.provider import KeyProvider, KeyRefs
from ..tenancy.scope import tenant_scope
from .models import OtaRelease
from .schemas import OtaReleaseCreate, OtaReleaseOut

#: Audit chain of platform-level events that belong to no tenant. A tenant id can never start
#: with ``_`` (``topic_id`` pattern), so this chain cannot collide with a tenant's.
PLATFORM_AUDIT_CHAIN = "_platform"
COMPONENT = "starkpel-edge"


def ota_key(keys: KeyProvider) -> tuple[str, bytes]:
    """``(key_id, public key)`` of the platform OTA signing key; created on first use."""
    keys.ensure_key(KeyRefs.OTA_SIGNING, "ed25519")
    public = keys.ed25519_public_bytes(KeyRefs.OTA_SIGNING)
    return "ota-" + hashlib.sha256(public).hexdigest()[:24], public


def register(pctx: PlatformContext, data: OtaReleaseCreate) -> OtaRelease:
    from ..devices.service import require_keys

    keys = require_keys(pctx.container)
    now = pctx.now()
    if data.not_after.tzinfo is None:
        raise unprocessable("invalid_window", "not_after must carry a time zone")
    if data.not_after <= now:
        raise unprocessable("invalid_window", "not_after must be in the future")
    names = [a.name for a in data.artifacts]
    if len(set(names)) != len(names):
        raise unprocessable("duplicate_artifact", "artifact names must be unique")
    existing = pctx.session.scalars(select(OtaRelease).where(
        OtaRelease.channel == data.channel, OtaRelease.version == data.version)).first()
    if existing is not None:
        raise conflict("release_exists", "a release with this channel and version already exists")
    release_id = str(uuid.uuid4())
    document: dict[str, Any] = {
        "ota_format": 1, "release_id": release_id, "component": COMPONENT, "channel": data.channel,
        "version": data.version, "target": data.target,
        "artifacts": [a.model_dump() for a in data.artifacts],
        "min_current_version": data.min_current_version, "allow_downgrade": data.allow_downgrade,
        "issued_at": rfc3339(now), "not_after": rfc3339(data.not_after),
    }
    if pctx.container.schemas.first_issue("ota-manifest", document) is not None:
        raise unprocessable("manifest_invalid", "the manifest does not validate against ota-manifest")
    key_id, _ = ota_key(keys)
    payload = json.dumps(document, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    envelope = {"payload": b64url_encode(payload), "sig": b64url_encode(keys.sign(KeyRefs.OTA_SIGNING, payload)),
                "key_id": key_id}
    row = OtaRelease(release_id=release_id, channel=data.channel, version=data.version, target=data.target,
                     key_id=key_id, envelope=json.dumps(envelope, separators=(",", ":")), not_after=data.not_after,
                     created_at=now, created_by=pctx.principal.subject)
    pctx.session.add(row)
    pctx.session.flush()
    with tenant_scope(pctx.session, PLATFORM_AUDIT_CHAIN):
        audit.append(pctx.session, PLATFORM_AUDIT_CHAIN, actor=pctx.actor, action="ota.register",
                     resource_type="ota_release", resource_id=release_id, outcome="success", at=now,
                     request_id=pctx.request_id)
    return row


def get_release(session: Session, release_id: str) -> OtaRelease:
    row = session.scalars(select(OtaRelease).where(OtaRelease.release_id == release_id)).first()
    if row is None:
        raise not_found("ota_release")
    return row


def page(session: Session, channel: str | None, after: int | None,
         limit: int) -> tuple[Sequence[OtaRelease], int | None]:
    query = select(OtaRelease).order_by(OtaRelease.id).limit(limit + 1)
    if channel is not None:
        query = query.where(OtaRelease.channel == channel)
    if after is not None:
        query = query.where(OtaRelease.id > after)
    rows = session.scalars(query).all()
    if len(rows) > limit:
        return rows[:limit], rows[limit - 1].id
    return rows, None


def release_out(row: OtaRelease) -> OtaReleaseOut:
    return OtaReleaseOut(release_id=row.release_id, channel=row.channel, version=row.version, target=row.target,
                         key_id=row.key_id, not_after=row.not_after, created_at=row.created_at,
                         envelope=json.loads(row.envelope))
