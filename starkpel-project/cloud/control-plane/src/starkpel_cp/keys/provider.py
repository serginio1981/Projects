"""Key provider: custody of the private keys the control plane itself uses.

The keys never leave the provider; callers ask it to sign. Keys held here (references in
:data:`KeyRefs`):

- ``tenants/<tenant>/device-ca`` (ECDSA P-256): the device certificate authority of one tenant;
- ``tenants/<tenant>/ticket-signing`` (Ed25519): rehearsal tickets of one tenant;
- ``platform/device-token`` (Ed25519): short-lived device access tokens (JWT, ``EdDSA``);
- ``platform/ota-signing`` (Ed25519): OTA manifests.

:class:`LocalFileKeyProvider` is the **development** implementation: one PKCS#8 PEM file per key,
created with mode 0600 in a directory with mode 0700, refused if its permissions are wider. A
production deployment implements :class:`KeyProvider` on top of a key-management service with
non-exportable keys (not implemented here: no such service can be exercised in this environment).
Bundle-signing private keys never reach the cloud and are not handled here.
"""

from __future__ import annotations

import json
import os
import re
import stat
import threading
from abc import ABC, abstractmethod
from pathlib import Path
from typing import Any, Literal

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey, Ed25519PublicKey

from ..crypto import b64url_encode

KeyAlgorithm = Literal["ed25519", "ec-p256"]
_REF_PATTERN = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_-]{0,63}(/[A-Za-z0-9][A-Za-z0-9_-]{0,63}){0,3}\Z")


class KeyProviderError(RuntimeError):
    """The provider cannot serve the key (missing configuration, wrong type, unsafe storage)."""


class KeyRefs:
    """Names of the keys of the control plane inside a provider."""

    DEVICE_TOKEN = "platform/device-token"  # noqa: S105 - a key name, not a key
    OTA_SIGNING = "platform/ota-signing"

    @staticmethod
    def device_ca(tenant_id: str) -> str:
        return f"tenants/{tenant_id}/device-ca"

    @staticmethod
    def ticket_signing(tenant_id: str) -> str:
        return f"tenants/{tenant_id}/ticket-signing"


class KeyProvider(ABC):
    """Operations on keys held by the provider. Implementations must be thread safe."""

    @abstractmethod
    def ensure_key(self, ref: str, algorithm: KeyAlgorithm) -> None:
        """Create the key ``ref`` if it does not exist (idempotent, safe under concurrency)."""

    @abstractmethod
    def public_key(self, ref: str) -> Ed25519PublicKey | ec.EllipticCurvePublicKey:
        """Public key of ``ref``."""

    @abstractmethod
    def sign(self, ref: str, message: bytes) -> bytes:
        """Signature of ``message``: raw 64 bytes for Ed25519, DER ECDSA-SHA256 for P-256."""

    @abstractmethod
    def sign_certificate(self, ref: str, builder: x509.CertificateBuilder) -> x509.Certificate:
        """Sign a certificate with the CA key ``ref`` (ECDSA with SHA-256)."""

    def ed25519_public_bytes(self, ref: str) -> bytes:
        key = self.public_key(ref)
        if not isinstance(key, Ed25519PublicKey):
            raise KeyProviderError(f"{ref} is not an Ed25519 key")
        return key.public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)

    def sign_jwt_eddsa(self, ref: str, claims: dict[str, Any], kid: str) -> str:
        """A compact JWS (``alg`` = ``EdDSA``) signed by the Ed25519 key ``ref``."""
        header = {"alg": "EdDSA", "typ": "JWT", "kid": kid}
        signing_input = (b64url_encode(json.dumps(header, separators=(",", ":")).encode())
                         + "." + b64url_encode(json.dumps(claims, separators=(",", ":")).encode()))
        return signing_input + "." + b64url_encode(self.sign(ref, signing_input.encode("ascii")))


class LocalFileKeyProvider(KeyProvider):
    """Development provider: private keys in files of a private directory."""

    def __init__(self, directory: Path) -> None:
        self.directory = Path(directory)
        self.directory.mkdir(parents=True, exist_ok=True, mode=0o700)
        os.chmod(self.directory, 0o700)
        self._lock = threading.Lock()
        self._cache: dict[str, Any] = {}

    def _path(self, ref: str) -> Path:
        if not _REF_PATTERN.match(ref):
            raise KeyProviderError("malformed key reference")
        return self.directory.joinpath(*ref.split("/")).with_suffix(".pem")

    def ensure_key(self, ref: str, algorithm: KeyAlgorithm) -> None:
        path = self._path(ref)
        with self._lock:
            if ref in self._cache or path.exists():
                self._check_type(self._load(ref), algorithm, ref)
                return
            key: Any = Ed25519PrivateKey.generate() if algorithm == "ed25519" else ec.generate_private_key(
                ec.SECP256R1())
            pem = key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                                    serialization.NoEncryption())
            path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            for parent in path.relative_to(self.directory).parents:
                os.chmod(self.directory / parent, 0o700)
            try:
                fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            except FileExistsError:  # another process created it first: use that one
                self._check_type(self._load(ref), algorithm, ref)
                return
            with os.fdopen(fd, "wb") as handle:
                handle.write(pem)
            self._cache[ref] = key

    @staticmethod
    def _check_type(key: Any, algorithm: KeyAlgorithm, ref: str) -> None:
        expected = Ed25519PrivateKey if algorithm == "ed25519" else ec.EllipticCurvePrivateKey
        if not isinstance(key, expected):
            raise KeyProviderError(f"{ref} exists with another algorithm")

    def _load(self, ref: str) -> Any:
        if ref in self._cache:
            return self._cache[ref]
        path = self._path(ref)
        try:
            mode = path.stat().st_mode
        except FileNotFoundError as exc:
            raise KeyProviderError(f"key {ref} does not exist") from exc
        if stat.S_IMODE(mode) & 0o077:
            raise KeyProviderError(f"key file of {ref} is readable by others; refusing to use it")
        key = serialization.load_pem_private_key(path.read_bytes(), password=None)
        self._cache[ref] = key
        return key

    def _private(self, ref: str) -> Any:
        with self._lock:
            return self._load(ref)

    def public_key(self, ref: str) -> Ed25519PublicKey | ec.EllipticCurvePublicKey:
        return self._private(ref).public_key()

    def sign(self, ref: str, message: bytes) -> bytes:
        key = self._private(ref)
        if isinstance(key, Ed25519PrivateKey):
            return key.sign(message)
        return key.sign(message, ec.ECDSA(hashes.SHA256()))

    def sign_certificate(self, ref: str, builder: x509.CertificateBuilder) -> x509.Certificate:
        key = self._private(ref)
        if not isinstance(key, ec.EllipticCurvePrivateKey):
            raise KeyProviderError(f"{ref} is not a CA key")
        return builder.sign(key, hashes.SHA256())


def provider_from_settings(directory: Path | None) -> KeyProvider | None:
    """The configured provider, or None when no provider is configured."""
    return None if directory is None else LocalFileKeyProvider(directory)
