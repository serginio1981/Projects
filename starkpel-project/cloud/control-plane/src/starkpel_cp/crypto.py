"""Ed25519 helpers shared by the modules (``contracts/specs/signed-documents.md``).

- Strict base64url (no padding, URL-safe alphabet, canonical spare bits).
- Rejection of degenerate public keys: encodings that are not canonical curve points and keys of
  small order (``[8]P`` is the identity). The ``cryptography`` library does not perform this
  check when it loads a key, so it is done here with integer arithmetic on edwards25519
  (RFC 8032, section 5.1.3 for the decoding).
- Signed envelopes ``{payload, sig, key_id}``: sealing (part B signs rehearsal tickets with it)
  and opening, in the order of section 5 of the contract.
"""

from __future__ import annotations

import base64
import hashlib
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey, Ed25519PublicKey

from .contracts import ContractSchemas, StrictJsonError, strict_json_loads

_B64URL_ALPHABET = frozenset("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_")


class Base64UrlError(ValueError):
    """Not strict, canonical, unpadded base64url."""


def b64url_encode(data: bytes) -> str:
    """Unpadded base64url."""
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def b64url_decode_strict(text: str) -> bytes:
    """Strict decoder: URL-safe alphabet only, no padding, possible length, zero spare bits."""
    if not isinstance(text, str) or not text or any(ch not in _B64URL_ALPHABET for ch in text):
        raise Base64UrlError("character outside the base64url alphabet, or empty")
    if len(text) % 4 == 1:
        raise Base64UrlError("impossible length")
    raw = base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))
    if b64url_encode(raw) != text:
        raise Base64UrlError("non-canonical encoding (spare bits are not zero)")
    return raw


# --- edwards25519 arithmetic (public data only; no secret-dependent branches matter here) -------

_P = (1 << 255) - 19
_D = (-121665 * pow(121666, _P - 2, _P)) % _P
_SQRT_M1 = pow(2, (_P - 1) // 4, _P)


def _decode_point(encoded: bytes) -> tuple[int, int, int, int] | None:
    """Decode a canonical 32-byte encoding into extended coordinates, or None."""
    if len(encoded) != 32:
        return None
    value = int.from_bytes(encoded, "little")
    sign, y = value >> 255, value & ((1 << 255) - 1)
    if y >= _P:
        return None  # non-canonical y
    u = (y * y - 1) % _P
    v = (_D * y * y + 1) % _P
    x = u * pow(v, 3, _P) * pow(u * pow(v, 7, _P), (_P - 5) // 8, _P) % _P
    if (v * x * x - u) % _P:
        x = x * _SQRT_M1 % _P
    if (v * x * x - u) % _P:
        return None  # not on the curve
    if x == 0 and sign:
        return None  # non-canonical sign of x = 0
    if x & 1 != sign:
        x = _P - x
    return x, y, 1, x * y % _P


def _double(point: tuple[int, int, int, int]) -> tuple[int, int, int, int]:
    x, y, z, _t = point  # dbl-2008-hwcd, a = -1
    a, b, c = x * x % _P, y * y % _P, 2 * z * z % _P
    h = (a + b) % _P
    e = (h - (x + y) * (x + y)) % _P
    g = (a - b) % _P
    f = (c + g) % _P
    return e * f % _P, g * h % _P, f * g % _P, e * h % _P


def _is_identity(point: tuple[int, int, int, int]) -> bool:
    x, y, z, _t = point
    return x % _P == 0 and (y - z) % _P == 0


def ed25519_public_key_problem(raw: bytes) -> str | None:
    """Why ``raw`` cannot be a trusted Ed25519 public key, or None when it is acceptable."""
    if len(raw) != 32:
        return "an Ed25519 public key has 32 bytes"
    point = _decode_point(raw)
    if point is None:
        return "not a canonical encoding of a curve point"
    for _ in range(3):
        point = _double(point)
    if _is_identity(point):
        return "key of small order"
    return None


def ed25519_verify(public_key: bytes, message: bytes, signature: bytes) -> bool:
    """Plain Ed25519 verification (no pre-hash, no context). Callers reject weak keys before."""
    if len(signature) != 64:
        return False
    try:
        Ed25519PublicKey.from_public_bytes(public_key).verify(signature, message)
    except (InvalidSignature, ValueError):
        return False
    return True


def derive_pipeline_key_id(public_key: bytes) -> str:
    """``key_id`` the case-preparation pipeline derives for a key: ``ed25519-`` + 32 hex of SHA-256."""
    return "ed25519-" + hashlib.sha256(public_key).hexdigest()[:32]


# --- signed envelopes -------------------------------------------------------------------------


@dataclass(frozen=True)
class TrustedKey:
    """A public key of a trust store with its permitted usages (``ticket``, ``bundle``, ``ota``)."""

    public_key: bytes
    usages: frozenset[str]


class EnvelopeError(ValueError):
    """Opening an envelope failed; ``code`` is the contract code (``unknown_key``, ...)."""

    def __init__(self, code: str, detail: str) -> None:
        super().__init__(f"{code}: {detail}")
        self.code = code


def seal_envelope(payload: bytes, private_key: Ed25519PrivateKey, key_id: str) -> dict[str, str]:
    """Sign the exact ``payload`` bytes and wrap them in a ``signed-envelope``."""
    if len(payload) > 65536:
        raise ValueError("a signed payload holds at most 65536 bytes")
    return {"payload": b64url_encode(payload), "sig": b64url_encode(private_key.sign(payload)), "key_id": key_id}


def open_envelope(
    envelope: Any,
    lookup: Callable[[str], TrustedKey | None],
    usage: str,
    schemas: ContractSchemas,
    document_schema: str,
    format_field: str,
) -> tuple[bytes, dict[str, Any]]:
    """Verify an envelope (steps 0 to 5 of ``signed-documents.md`` section 5).

    Returns the exact payload bytes and the parsed document. Raises :class:`EnvelopeError` with
    the contract code, or ``ValueError`` for step 0 (the envelope itself does not validate).
    """
    if schemas.first_issue("signed-envelope", envelope) is not None:
        raise ValueError("the envelope does not validate against signed-envelope.schema.json")
    key = lookup(envelope["key_id"])
    if key is None or usage not in key.usages:
        raise EnvelopeError("unknown_key", "key_id is not trusted for this usage")
    try:
        signature = b64url_decode_strict(envelope["sig"])
        payload = b64url_decode_strict(envelope["payload"])
    except Base64UrlError as exc:
        raise EnvelopeError("signature_invalid", "base64url decoding failed") from exc
    if not ed25519_verify(key.public_key, payload, signature):
        raise EnvelopeError("signature_invalid", "the signature does not verify")
    try:
        document = strict_json_loads(payload)
    except StrictJsonError as exc:
        raise EnvelopeError("payload_invalid", "the payload is not strict JSON") from exc
    if not isinstance(document, dict):
        raise EnvelopeError("payload_invalid", "the payload is not a JSON object")
    if document.get(format_field) != 1:
        raise EnvelopeError("unsupported_format", f"{format_field} is not 1")
    if schemas.first_issue(document_schema, document) is not None:
        raise EnvelopeError("payload_invalid", f"the payload does not validate against {document_schema}")
    return payload, document
