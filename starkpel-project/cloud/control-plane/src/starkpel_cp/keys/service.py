"""Rules of the trust store: only well-formed, non-weak Ed25519 keys; revocation is final."""

from __future__ import annotations

import re
from collections.abc import Sequence

from ..context import TenantContext
from ..crypto import derive_pipeline_key_id, ed25519_public_key_problem
from ..errors import conflict, not_found, unprocessable
from ..tenancy.repository import TenantRepository
from .models import SigningKey
from .schemas import SigningKeyCreate

_DERIVED_KEY_ID = re.compile(r"^ed25519-[0-9a-f]{32}\Z")


def register(ctx: TenantContext, data: SigningKeyCreate) -> SigningKey:
    raw = bytes.fromhex(data.public_key_hex)
    problem = ed25519_public_key_problem(raw)
    if problem is not None:
        raise unprocessable("weak_public_key", problem)
    if _DERIVED_KEY_ID.match(data.key_id) and data.key_id != derive_pipeline_key_id(raw):
        raise unprocessable("key_id_mismatch", "a key_id of the form ed25519-<hex> must derive from the key")
    if ctx.repo.one_or_none(SigningKey, SigningKey.key_id == data.key_id) is not None:
        raise conflict("key_id_exists", "a key with this key_id is registered (revoked keys keep their id)")
    if ctx.repo.one_or_none(SigningKey, SigningKey.public_key_hex == data.public_key_hex) is not None:
        raise conflict("public_key_exists", "this public key is registered under another key_id")
    key = SigningKey(key_id=data.key_id, algorithm="ed25519", usage="bundle", public_key_hex=data.public_key_hex,
                     status="active", created_at=ctx.now(), created_by=ctx.principal.subject)
    ctx.repo.add(key)
    ctx.session.flush()
    ctx.audit("signing_key.register", "signing_key", key.key_id)
    return key


def get(repo: TenantRepository, key_id: str) -> SigningKey:
    key = repo.one_or_none(SigningKey, SigningKey.key_id == key_id)
    if key is None:
        raise not_found("signing key")
    return key


def page(repo: TenantRepository, after: int | None, limit: int) -> tuple[Sequence[SigningKey], int | None]:
    return repo.page(SigningKey, after=after, limit=limit, id_column=SigningKey.id)


def revoke(ctx: TenantContext, key: SigningKey, reason: str) -> SigningKey:
    if key.status == "revoked":
        raise conflict("key_already_revoked", "the key is already revoked")
    key.status = "revoked"
    key.revoked_at = ctx.now()
    key.revoked_by = ctx.principal.subject
    key.revoke_reason = reason
    ctx.session.flush()
    ctx.audit("signing_key.revoke", "signing_key", key.key_id)
    return key


def lookup(repo: TenantRepository, key_id: str) -> SigningKey | None:
    """The key of this tenant named ``key_id`` (any status), for bundle verification."""
    return repo.one_or_none(SigningKey, SigningKey.key_id == key_id)
