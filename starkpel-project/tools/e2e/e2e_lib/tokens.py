"""Ephemeral token issuer for the demonstration: user tokens (ES256, JWKS file) and the device
proof-of-possession assertion exchanged at ``POST /api/v1/device/token``."""

from __future__ import annotations

import base64
import hashlib
import json
import secrets
import time
import uuid
from pathlib import Path
from typing import Any

import jwt
from cryptography import x509
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import ec

DEVICE_ASSERTION_AUDIENCE = "urn:starkpel:control-plane:device-token-endpoint"


def b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


class Issuer:
    """An identity provider that exists only for one run: its private key never leaves memory."""

    def __init__(self, issuer: str, audience: str) -> None:
        self.issuer = issuer
        self.audience = audience
        self._key = ec.generate_private_key(ec.SECP256R1())
        self.kid = "e2e-" + secrets.token_hex(8)

    def jwks(self) -> dict[str, Any]:
        numbers = self._key.public_key().public_numbers()
        return {"keys": [{"kty": "EC", "crv": "P-256", "x": b64url(numbers.x.to_bytes(32, "big")),
                          "y": b64url(numbers.y.to_bytes(32, "big")), "kid": self.kid, "alg": "ES256",
                          "use": "sig"}]}

    def write_jwks(self, path: Path) -> None:
        path.write_text(json.dumps(self.jwks()), encoding="utf-8")

    def token(self, sub: str, roles: list[str], tenant_id: str | None, *, lifetime_s: int = 3600) -> str:
        now = int(time.time())
        claims: dict[str, Any] = {"iss": self.issuer, "aud": self.audience, "sub": sub, "iat": now, "nbf": now,
                                  "exp": now + lifetime_s, "roles": roles, "jti": str(uuid.uuid4())}
        if tenant_id is not None:
            claims["tenant_id"] = tenant_id
        return jwt.encode(claims, self._key, algorithm="ES256", headers={"kid": self.kid})


def cert_thumbprint(cert_pem: str) -> str:
    """``x5t#S256``: base64url of the SHA-256 of the certificate DER."""
    cert = x509.load_pem_x509_certificate(cert_pem.encode("ascii"))
    return b64url(hashlib.sha256(cert.public_bytes(serialization.Encoding.DER)).digest())


def device_assertion(key_pem: bytes, cert_pem: str, device_id: str, tenant_id: str, *, lifetime_s: int = 60) -> str:
    """Assertion signed with the device key (ES256), bound to its certificate."""
    key = serialization.load_pem_private_key(key_pem, password=None)
    if not isinstance(key, ec.EllipticCurvePrivateKey):
        raise ValueError("the device key is not an ECDSA key")
    now = int(time.time())
    claims = {"iss": device_id, "sub": device_id, "tenant_id": tenant_id, "aud": DEVICE_ASSERTION_AUDIENCE,
              "iat": now, "exp": now + lifetime_s, "jti": secrets.token_hex(16)}
    return jwt.encode(claims, key, algorithm="ES256", headers={"x5t#S256": cert_thumbprint(cert_pem)})
