"""File-system helpers: all-or-nothing output directories and path relations."""

from __future__ import annotations

import contextlib
import os
import secrets
import shutil
from collections.abc import Iterator
from pathlib import Path

__all__ = ["OutputDirError", "is_within", "staged_output_dir", "write_bytes_new"]


class OutputDirError(RuntimeError):
    """The output directory cannot be used."""


def is_within(path: Path, ancestor: Path) -> bool:
    """True if ``path`` equals ``ancestor`` or lies inside it (both resolved; symlinks
    followed for the existing part)."""
    p = path.resolve()
    a = ancestor.resolve()
    return p == a or a in p.parents


@contextlib.contextmanager
def staged_output_dir(final: Path) -> Iterator[Path]:
    """Yield a fresh staging directory next to ``final``; on normal exit it is renamed to
    ``final``, on error it is deleted. ``final`` must not exist, or be an empty directory, so
    that a failed run leaves nothing behind and nothing is overwritten."""
    if final.is_symlink():
        raise OutputDirError("output path is a symbolic link")
    if final.exists():
        if not final.is_dir():
            raise OutputDirError("output path exists and is not a directory")
        if any(final.iterdir()):
            raise OutputDirError("output directory exists and is not empty")
    parent = final.absolute().parent
    parent.mkdir(parents=True, exist_ok=True)
    staging = parent / f".{final.name}.partial-{secrets.token_hex(6)}"
    staging.mkdir(mode=0o755)
    try:
        yield staging
    except BaseException:
        shutil.rmtree(staging, ignore_errors=True)
        raise
    try:
        if final.exists():
            final.rmdir()
        os.rename(staging, final)
    except OSError as exc:
        shutil.rmtree(staging, ignore_errors=True)
        raise OutputDirError(f"cannot move the output into place: {exc.strerror}") from exc


def write_bytes_new(path: Path, data: bytes, mode: int = 0o644) -> None:
    """Write ``data`` to a file that must not exist yet."""
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, mode)
    try:
        view = memoryview(data)
        while view:
            written = os.write(fd, view)
            view = view[written:]
    finally:
        os.close(fd)
