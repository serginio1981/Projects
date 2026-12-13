"""Object store on the local file system (development and tests)."""

from __future__ import annotations

import hashlib
import os
import shutil
import tempfile
from collections.abc import Iterator
from pathlib import Path

from .base import (
    CHUNK_SIZE,
    ObjectExistsError,
    ObjectNotFoundError,
    ObjectStore,
    StorageError,
    check_key,
    check_prefix,
)


def _sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(CHUNK_SIZE), b""):
            digest.update(chunk)
    return digest.hexdigest()


class LocalObjectStore(ObjectStore):
    """Objects are files under ``root``; the key is the relative path."""

    def __init__(self, root: Path) -> None:
        root.mkdir(parents=True, exist_ok=True)
        self.root = root.resolve()

    def _path(self, key: str) -> Path:
        path = self.root / check_key(key)
        # Defence in depth against links planted inside the root: the real path must stay inside.
        real = Path(os.path.realpath(path))
        if real != self.root and self.root not in real.parents:
            raise StorageError("object path escapes the storage root")
        return path

    def put_file(self, key: str, source: Path) -> None:
        path = self._path(key)
        if path.exists():
            if _sha256_file(path) != _sha256_file(source):
                raise ObjectExistsError("different content already stored under this key")
            return
        path.parent.mkdir(parents=True, exist_ok=True)
        fd, tmp_name = tempfile.mkstemp(dir=path.parent, prefix=".upload-")
        try:
            with os.fdopen(fd, "wb") as out, source.open("rb") as src:
                shutil.copyfileobj(src, out, CHUNK_SIZE)
                out.flush()
                os.fsync(out.fileno())
            try:
                os.link(tmp_name, path)  # atomic create-only
            except FileExistsError:
                if _sha256_file(path) != _sha256_file(Path(tmp_name)):
                    raise ObjectExistsError("different content already stored under this key") from None
        finally:
            Path(tmp_name).unlink(missing_ok=True)

    def _put_bytes(self, key: str, data: bytes) -> None:
        fd, tmp_name = tempfile.mkstemp(prefix=".bytes-")
        try:
            with os.fdopen(fd, "wb") as out:
                out.write(data)
            self.put_file(key, Path(tmp_name))
        finally:
            Path(tmp_name).unlink(missing_ok=True)

    def get_bytes(self, key: str) -> bytes:
        path = self._path(key)
        try:
            return path.read_bytes()
        except FileNotFoundError as exc:
            raise ObjectNotFoundError(key) from exc

    def iter_chunks(self, key: str) -> Iterator[bytes]:
        path = self._path(key)
        try:
            handle = path.open("rb")
        except FileNotFoundError as exc:
            raise ObjectNotFoundError(key) from exc

        def chunks() -> Iterator[bytes]:
            with handle:
                yield from iter(lambda: handle.read(CHUNK_SIZE), b"")

        return chunks()

    def size(self, key: str) -> int:
        try:
            return self._path(key).stat().st_size
        except FileNotFoundError as exc:
            raise ObjectNotFoundError(key) from exc

    def exists(self, key: str) -> bool:
        return self._path(key).is_file()

    def delete(self, key: str) -> None:
        path = self._path(key)
        path.unlink(missing_ok=True)
        parent = path.parent
        while parent != self.root:
            try:
                parent.rmdir()  # only removes empty directories
            except OSError:
                break
            parent = parent.parent

    def list_keys(self, prefix: str) -> list[str]:
        base = self.root / check_prefix(prefix)
        if not base.is_dir():
            return []
        keys = []
        for path in base.rglob("*"):
            if path.is_file() and not path.name.startswith("."):
                keys.append(path.relative_to(self.root).as_posix())
        return sorted(keys)

    def ping(self) -> None:
        if not self.root.is_dir() or not os.access(self.root, os.W_OK):
            raise StorageError("storage root is not a writable directory")
