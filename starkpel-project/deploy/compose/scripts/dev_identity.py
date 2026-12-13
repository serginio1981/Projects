"""Development identity provider for the Compose stack: a local key, its JWKS and signed tokens.

ONLY FOR DEVELOPMENT. Production uses the OIDC provider of the installation; this script exists so
that the development stack can be used without one. The private key is written to the directory
given (``./local`` by default, ignored by git) with mode 0600 and never leaves it.

    python scripts/dev_identity.py init                     # local/dev-idp-key.pem + local/jwks.json
    python scripts/dev_identity.py token --sub alice --roles platform_admin
    python scripts/dev_identity.py token --sub bob --tenant demo --roles tenant_admin,case_engineer

The token carries the claims the control plane reads (``security/jwt.py``): ``iss``, ``aud``,
``sub``, ``exp``, ``iat``, ``nbf``, ``roles`` and, for tenant users, ``tenant_id``. Issuer and
audience default to the values of ``.env`` (``CP_JWT_ISSUER``, ``CP_JWT_AUDIENCE``) when they are
exported in the environment. Requires ``cryptography`` and ``PyJWT``.
"""

from __future__ import annotations

import argparse
import base64
import json
import os
import sys
import time
from pathlib import Path

import jwt
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import ec

KEY_FILE = "dev-idp-key.pem"
JWKS_FILE = "jwks.json"
KID = "dev-idp-1"


def _b64url(value: int) -> str:
    return base64.urlsafe_b64encode(value.to_bytes(32, "big")).rstrip(b"=").decode("ascii")


def init(directory: Path) -> None:
    """Create the key and the JWKS. Refuses to overwrite an existing key."""
    directory.mkdir(parents=True, exist_ok=True)
    key_path = directory / KEY_FILE
    key = ec.generate_private_key(ec.SECP256R1())
    pem = key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                            serialization.NoEncryption())
    fd = os.open(key_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "wb") as handle:
        handle.write(pem)
    numbers = key.public_key().public_numbers()
    jwks = {"keys": [{"kty": "EC", "crv": "P-256", "x": _b64url(numbers.x), "y": _b64url(numbers.y),
                      "kid": KID, "alg": "ES256", "use": "sig"}]}
    (directory / JWKS_FILE).write_text(json.dumps(jwks, indent=2) + "\n", encoding="utf-8")


def token(directory: Path, issuer: str, audience: str, subject: str, roles: list[str], tenant: str | None,
          ttl_s: int) -> str:
    """A signed ES256 token for the development stack."""
    key = serialization.load_pem_private_key((directory / KEY_FILE).read_bytes(), password=None)
    now = int(time.time())
    claims: dict[str, object] = {"iss": issuer, "aud": audience, "sub": subject, "iat": now, "nbf": now,
                                 "exp": now + ttl_s, "roles": roles}
    if tenant is not None:
        claims["tenant_id"] = tenant
    return jwt.encode(claims, key, algorithm="ES256", headers={"kid": KID})  # type: ignore[arg-type]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--dir", type=Path, default=Path("local"), help="directory of the key and the JWKS")
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("init", help="create the key and the JWKS")
    tok = sub.add_parser("token", help="print a signed token")
    tok.add_argument("--issuer", default=os.environ.get("CP_JWT_ISSUER"))
    tok.add_argument("--audience", default=os.environ.get("CP_JWT_AUDIENCE"))
    tok.add_argument("--sub", required=True, help="opaque user identifier")
    tok.add_argument("--roles", required=True, help="comma-separated roles")
    tok.add_argument("--tenant", default=None, help="tenant_id (omit for platform_admin)")
    tok.add_argument("--ttl", type=int, default=3600, help="lifetime in seconds")
    args = parser.parse_args(argv)
    if args.command == "init":
        try:
            init(args.dir)
        except FileExistsError:
            print(f"{args.dir / KEY_FILE} already exists; remove it to start over", file=sys.stderr)
            return 1
        print(f"wrote {args.dir / KEY_FILE} (private, 0600) and {args.dir / JWKS_FILE}")
        return 0
    if not args.issuer or not args.audience:
        print("--issuer and --audience are required (or export CP_JWT_ISSUER and CP_JWT_AUDIENCE)", file=sys.stderr)
        return 1
    roles = [role for role in args.roles.split(",") if role]
    print(token(args.dir, args.issuer, args.audience, args.sub, roles, args.tenant, args.ttl))
    return 0


if __name__ == "__main__":
    sys.exit(main())
