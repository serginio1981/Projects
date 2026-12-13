"""Object storage interface.

Keys are built by the control plane from validated identifiers (``tenants/{tenant_id}/...``) and
checked again here: segments of ``[A-Za-z0-9][A-Za-z0-9._-]*``, separated by single ``/``, at
most 1024 characters. A segment can therefore never be empty, ``.`` or ``..``, and a key can
never be absolute: there is no path traversal by construction.

Writes are create-only and idempotent: writing a key that already holds the same bytes succeeds,
writing different bytes to an existing key fails (bundles are immutable, content-addressed).
"""

from __future__ import annotations

import re
from abc import ABC, abstractmethod
from collections.abc import Iterator
from pathlib import Path

_SEGMENT = r"[A-Za-z0-9][A-Za-z0-9._-]*"
_KEY_PATTERN = re.compile(rf"^{_SEGMENT}(/{_SEGMENT})*\Z")
_PREFIX_PATTERN = re.compile(rf"^({_SEGMENT}/)+\Z")
MAX_KEY_LENGTH = 1024
CHUNK_SIZE = 1024 * 1024


class StorageError(Exception):
    """The store failed or refused an operation."""


class InvalidKeyError(StorageError, ValueError):
    """The key does not follow the key grammar."""


class ObjectExistsError(StorageError):
    """A create-only write found different content under the key."""


class ObjectNotFoundError(StorageError, KeyError):
    """No object under the key."""


def check_key(key: str) -> str:
    if not isinstance(key, str) or len(key) > MAX_KEY_LENGTH or not _KEY_PATTERN.match(key):
        raise InvalidKeyError("invalid object key")
    return key


def check_prefix(prefix: str) -> str:
    """A prefix is one or more whole segments followed by ``/`` (never empty: no store-wide deletes)."""
    if not isinstance(prefix, str) or len(prefix) > MAX_KEY_LENGTH or not _PREFIX_PATTERN.match(prefix):
        raise InvalidKeyError("invalid object key prefix")
    return prefix


class ObjectStore(ABC):
    """Storage of immutable objects addressed by key."""

    @abstractmethod
    def put_file(self, key: str, source: Path) -> None:
        """Store the bytes of ``source`` under ``key`` (create-only, idempotent for equal bytes)."""

    def put_bytes(self, key: str, data: bytes) -> None:
        """Store ``data`` under ``key`` (create-only, idempotent for equal bytes)."""
        self._put_bytes(check_key(key), data)

    @abstractmethod
    def _put_bytes(self, key: str, data: bytes) -> None: ...

    @abstractmethod
    def get_bytes(self, key: str) -> bytes:
        """The whole object (small objects only)."""

    @abstractmethod
    def iter_chunks(self, key: str) -> Iterator[bytes]:
        """The object in chunks (raises :class:`ObjectNotFoundError` before yielding if missing)."""

    @abstractmethod
    def size(self, key: str) -> int:
        """Size in bytes."""

    @abstractmethod
    def exists(self, key: str) -> bool: ...

    @abstractmethod
    def delete(self, key: str) -> None:
        """Remove the object; deleting a missing key is not an error."""

    @abstractmethod
    def list_keys(self, prefix: str) -> list[str]:
        """Keys under ``prefix``, sorted."""

    def delete_prefix(self, prefix: str) -> int:
        """Remove every object under ``prefix``; returns how many were removed."""
        keys = self.list_keys(check_prefix(prefix))
        for key in keys:
            self.delete(key)
        return len(keys)

    @abstractmethod
    def ping(self) -> None:
        """Raise :class:`StorageError` when the store is not reachable."""
