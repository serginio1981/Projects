"""Ed25519 bundle-signing keys: generation, loading, ``key_id`` and degenerate-key rejection.

- The private key is written as unencrypted PKCS#8 PEM with permissions 0600, created
  exclusively (never overwritten), and refused inside a git working tree.
- ``key_id`` = ``"ed25519-"`` + the first 32 hexadecimal characters (128 bits) of the SHA-256
  of the raw 32-byte public key. It only *selects* a key in the verifier's trust store; the
  signature is always checked with the key itself.
- Public keys of small order, non-canonical encodings and encodings that are not curve points
  are rejected when loaded (``contracts/specs/signed-documents.md``, section 4). The
  ``cryptography`` library does not perform this check, so it is done here with plain integer
  arithmetic on edwards25519.
"""

from __future__ import annotations

import hashlib
import os
import stat
from dataclasses import dataclass
from pathlib import Path

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import (
    Ed25519PrivateKey,
    Ed25519PublicKey,
)

from .contracts import StrictJsonError, dump_json_bytes, strict_json_loads

__all__ = [
    "KEY_USAGES",
    "KeyFileError",
    "KeyPairPaths",
    "TrustedKey",
    "WeakPublicKeyError",
    "derive_key_id",
    "find_git_worktree",
    "generate_keypair",
    "load_private_key",
    "load_public_key",
    "public_key_weakness",
    "raw_public_key",
    "verify_detached",
]

# --- edwards25519 arithmetic (only used to reject degenerate public keys) -------------------

_P = 2**255 - 19
_D = (-121665 * pow(121666, _P - 2, _P)) % _P
_SQRT_M1 = pow(2, (_P - 1) // 4, _P)


def _decode_point(encoded: bytes) -> tuple[int, int] | None:
    """Decode a canonical point encoding; ``None`` if it is non-canonical or not on the curve."""
    if len(encoded) != 32:
        return None
    value = int.from_bytes(encoded, "little")
    sign = value >> 255
    y = value & ((1 << 255) - 1)
    if y >= _P:
        return None  # non-canonical encoding of y
    u = (y * y - 1) % _P
    v = (_D * y * y + 1) % _P
    x2 = (u * pow(v, _P - 2, _P)) % _P
    if x2 == 0:
        if sign:
            return None  # x = 0 with the sign bit set: non-canonical
        return (0, y)
    x = pow(x2, (_P + 3) // 8, _P)
    if (x * x - x2) % _P != 0:
        x = (x * _SQRT_M1) % _P
    if (x * x - x2) % _P != 0:
        return None  # not a curve point
    if (x & 1) != sign:
        x = _P - x
    return (x, y)


def _add(p1: tuple[int, int], p2: tuple[int, int]) -> tuple[int, int]:
    """Affine addition on -x^2 + y^2 = 1 + d x^2 y^2 (complete for edwards25519)."""
    x1, y1 = p1
    x2, y2 = p2
    t = (_D * x1 * x2 * y1 * y2) % _P
    x3 = ((x1 * y2 + y1 * x2) * pow(1 + t, _P - 2, _P)) % _P
    y3 = ((y1 * y2 + x1 * x2) * pow((1 - t) % _P, _P - 2, _P)) % _P
    return (x3, y3)


def public_key_weakness(raw: bytes) -> str | None:
    """Return why ``raw`` is not acceptable as an Ed25519 public key, or ``None`` if it is.

    Reasons: wrong length, not a canonical curve point, small order ([8]P is the identity).
    """
    if len(raw) != 32:
        return "public key must be 32 bytes"
    point = _decode_point(raw)
    if point is None:
        return "public key is not a canonical encoding of a curve point"
    q = point
    for _ in range(3):
        q = _add(q, q)
    if q == (0, 1):
        return "public key has small order"
    return None


# --- key files --------------------------------------------------------------------------------


class KeyFileError(RuntimeError):
    """A key file cannot be created or loaded."""


class WeakPublicKeyError(KeyFileError):
    """The public key is degenerate (small order, non-canonical or not a curve point)."""


@dataclass(frozen=True)
class KeyPairPaths:
    """Files written by :func:`generate_keypair`."""

    private_key: Path
    public_key_json: Path
    public_key_hex: Path
    key_id: str
    public_key_hex_value: str


#: Key usages of the trust store (``contracts/specs/signed-documents.md``, section 4).
KEY_USAGES = ("ticket", "bundle", "ota")


@dataclass(frozen=True)
class TrustedKey:
    """One entry of a verifier's trust store: the key and its allowed usages. A valid
    signature by a key without the required usage counts as an unknown key."""

    key_id: str
    public_key: bytes
    usages: tuple[str, ...] = ("bundle",)

    def verify(self, signature: bytes, message: bytes) -> bool:
        """True if ``signature`` is a valid Ed25519 signature of ``message`` by this key."""
        return verify_detached(self.public_key, signature, message)


def raw_public_key(key: Ed25519PublicKey) -> bytes:
    """Raw 32-byte encoding of a public key."""
    return key.public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)


def derive_key_id(public_key: bytes) -> str:
    """``key_id`` of a raw public key: ``ed25519-`` + first 32 hex chars of its SHA-256."""
    return "ed25519-" + hashlib.sha256(public_key).hexdigest()[:32]


def verify_detached(public_key: bytes, signature: bytes, message: bytes) -> bool:
    """Verify a detached Ed25519 signature (64 raw bytes) over the exact ``message`` bytes."""
    if len(signature) != 64 or public_key_weakness(public_key) is not None:
        return False
    try:
        Ed25519PublicKey.from_public_bytes(public_key).verify(signature, message)
    except InvalidSignature:
        return False
    return True


def find_git_worktree(path: Path) -> Path | None:
    """Return the root of the git working tree that contains ``path`` (existing or not)."""
    current = path.absolute()
    while not current.exists():
        current = current.parent
    current = current.resolve()
    for candidate in (current, *current.parents):
        if (candidate / ".git").exists():
            return candidate
    return None


def generate_keypair(
    out_dir: Path, name: str = "bundle_signing", *, allow_inside_git_worktree: bool = False
) -> KeyPairPaths:
    """Create an Ed25519 key pair in ``out_dir``.

    Writes ``<name>.key`` (PKCS#8 PEM, mode 0600, created exclusively),
    ``<name>.pub.json`` (``key_id``, algorithm, raw public key in hex, usage) and
    ``<name>.pub.hex`` (64 hex characters and a newline). Refuses to write inside a git
    working tree unless ``allow_inside_git_worktree`` is true, and never overwrites a file.
    """
    worktree = find_git_worktree(out_dir)
    if worktree is not None and not allow_inside_git_worktree:
        raise KeyFileError(
            "refusing to write a private key inside a git working tree; "
            "choose a directory outside any repository"
        )
    out_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
    private_path = out_dir / f"{name}.key"
    json_path = out_dir / f"{name}.pub.json"
    hex_path = out_dir / f"{name}.pub.hex"
    for path in (private_path, json_path, hex_path):
        if path.exists() or path.is_symlink():
            raise KeyFileError(
                f"{path.name} already exists in the output directory; not overwritten"
            )

    key = Ed25519PrivateKey.generate()
    pem = key.private_bytes(
        serialization.Encoding.PEM,
        serialization.PrivateFormat.PKCS8,
        serialization.NoEncryption(),
    )
    public = raw_public_key(key.public_key())
    key_id = derive_key_id(public)

    fd = os.open(private_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        os.fchmod(fd, 0o600)
        os.write(fd, pem)
    finally:
        os.close(fd)

    public_doc = {
        "key_id": key_id,
        "algorithm": "ed25519",
        "public_key_hex": public.hex(),
        "usage": ["bundle"],
    }
    _write_new(json_path, dump_json_bytes(public_doc))
    _write_new(hex_path, (public.hex() + "\n").encode("ascii"))
    return KeyPairPaths(private_path, json_path, hex_path, key_id, public.hex())


def _write_new(path: Path, data: bytes) -> None:
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o644)
    try:
        os.write(fd, data)
    finally:
        os.close(fd)


def load_private_key(path: Path) -> tuple[Ed25519PrivateKey, str]:
    """Load a PKCS#8 PEM Ed25519 private key; return it with its ``key_id``.

    Refuses files readable or writable by group or others (like OpenSSH does), symlinks and
    non-Ed25519 keys. Error messages never include key material.
    """
    try:
        st = os.lstat(path)
    except FileNotFoundError as exc:
        raise KeyFileError("private key file not found") from exc
    if stat.S_ISLNK(st.st_mode) or not stat.S_ISREG(st.st_mode):
        raise KeyFileError("private key path must be a regular file, not a link")
    if st.st_mode & 0o077:
        raise KeyFileError(
            f"private key file permissions {stat.S_IMODE(st.st_mode):04o} are too open; "
            "use 0600"
        )
    try:
        key = serialization.load_pem_private_key(path.read_bytes(), password=None)
    except (ValueError, TypeError) as exc:
        raise KeyFileError("private key file is not an unencrypted PKCS#8 PEM key") from exc
    if not isinstance(key, Ed25519PrivateKey):
        raise KeyFileError("private key is not an Ed25519 key")
    return key, derive_key_id(raw_public_key(key.public_key()))


def load_public_key(path: Path) -> TrustedKey:
    """Load a public key into a trust-store entry.

    Accepted formats: the ``<name>.pub.json`` written by :func:`generate_keypair` (its
    ``key_id`` is used as given; its ``usage`` list, when present, gives the allowed usages
    and must only name ``ticket``, ``bundle`` or ``ota``) or a text file with the raw key as
    64 hexadecimal characters (the ``key_id`` is derived and the usage is ``bundle``: the
    file is given explicitly to verify bundles). Degenerate keys raise
    :class:`WeakPublicKeyError`.
    """
    try:
        data = path.read_bytes()
    except OSError as exc:
        raise KeyFileError("public key file cannot be read") from exc
    key_id: str | None = None
    usages: tuple[str, ...] = ("bundle",)
    hex_value: str
    stripped = data.strip()
    if stripped.startswith(b"{"):
        try:
            doc = strict_json_loads(data)
        except StrictJsonError as exc:
            raise KeyFileError(f"public key file is not strict JSON: {exc}") from exc
        if not isinstance(doc, dict) or doc.get("algorithm") != "ed25519":
            raise KeyFileError("public key JSON must have algorithm 'ed25519'")
        if not isinstance(doc.get("public_key_hex"), str):
            raise KeyFileError("public key JSON lacks public_key_hex")
        if "key_id" in doc:
            if not isinstance(doc["key_id"], str) or not doc["key_id"]:
                raise KeyFileError("public key JSON has an invalid key_id")
            key_id = doc["key_id"]
        if "usage" in doc:
            usage = doc["usage"]
            if (
                not isinstance(usage, list)
                or not all(isinstance(u, str) and u in KEY_USAGES for u in usage)
                or len(set(usage)) != len(usage)
            ):
                raise KeyFileError(
                    "public key JSON has an invalid usage list (allowed: ticket, bundle, ota)"
                )
            usages = tuple(usage)
        hex_value = doc["public_key_hex"]
    else:
        try:
            hex_value = stripped.decode("ascii")
        except UnicodeDecodeError as exc:
            raise KeyFileError("public key file is neither JSON nor hexadecimal text") from exc
    if len(hex_value) != 64 or any(c not in "0123456789abcdefABCDEF" for c in hex_value):
        raise KeyFileError("public key must be 64 hexadecimal characters")
    raw = bytes.fromhex(hex_value)
    weakness = public_key_weakness(raw)
    if weakness is not None:
        raise WeakPublicKeyError(weakness)
    return TrustedKey(key_id if key_id is not None else derive_key_id(raw), raw, usages)
