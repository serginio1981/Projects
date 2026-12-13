"""Reading an uploaded bundle archive without trusting it.

Format (decided by this component, ``docs/09-nube.md`` section 4.1): an **uncompressed POSIX tar**
holding ``manifest.json``, ``manifest.sig`` and ``blobs/<name>.bin`` (an optional ``blobs/``
directory entry and a leading ``./`` are accepted). Nothing is ever extracted with
``tarfile.extract``: each regular member is copied, by its own validated name, into files that
this module names itself inside a private staging directory, so no member can write outside it.
"""

from __future__ import annotations

import hashlib
import re
import tarfile
from dataclasses import dataclass, field
from pathlib import Path

from ..errors import ApiProblem, payload_too_large

MANIFEST = "manifest.json"
SIGNATURE = "manifest.sig"
MAX_SIGNATURE_BYTES = 1024
BLOB_ENTRY = re.compile(r"^blobs/([a-z0-9][a-z0-9_.-]{0,63})\.bin\Z")
_COPY_CHUNK = 1024 * 1024


def rejected(code: str, detail: str) -> ApiProblem:
    """A bundle refused by verification (nothing is stored)."""
    return ApiProblem(422, code, "Unprocessable Content", detail)


@dataclass(frozen=True)
class StagedBlob:
    path: Path
    size: int
    sha256: str


@dataclass
class StagedArchive:
    manifest: bytes | None = None
    signature: bytes | None = None
    blobs: dict[str, StagedBlob] = field(default_factory=dict)


@dataclass(frozen=True)
class ArchiveLimits:
    max_entries: int
    max_manifest_bytes: int
    max_total_bytes: int


def _normalized_name(raw: str) -> str:
    if raw.startswith("/") or "\\" in raw or "\x00" in raw:
        raise rejected("archive_path_rejected", "absolute paths and backslashes are not allowed")
    name = raw[2:] if raw.startswith("./") else raw
    parts = name.rstrip("/").split("/")
    if any(part in {"", ".", ".."} for part in parts):
        raise rejected("archive_path_rejected", "paths with '..', '.' or empty segments are not allowed")
    return name


def _copy(source: tarfile.ExFileObject, target: Path, expected: int) -> StagedBlob:
    digest = hashlib.sha256()
    size = 0
    with target.open("xb") as out:
        while chunk := source.read(_COPY_CHUNK):
            size += len(chunk)
            digest.update(chunk)
            out.write(chunk)
    if size != expected:
        raise rejected("archive_invalid", "truncated archive member")
    return StagedBlob(target, size, digest.hexdigest())


def stage(archive: Path, staging: Path, limits: ArchiveLimits) -> StagedArchive:
    """Validate every member and copy the accepted ones into ``staging`` (created here)."""
    staging.mkdir(mode=0o700)
    result = StagedArchive()
    seen: set[str] = set()
    total = 0
    try:
        with tarfile.open(archive, mode="r:") as tar:
            count = 0
            while (member := tar.next()) is not None:
                count += 1
                if count > limits.max_entries:
                    raise rejected("archive_too_many_entries", f"more than {limits.max_entries} entries")
                name = _normalized_name(member.name)
                if member.issym() or member.islnk():
                    raise rejected("archive_link_rejected", "links are not allowed in a bundle")
                if member.isdir():
                    if name.rstrip("/") != "blobs":
                        raise rejected("archive_unexpected_entry", "the only directory allowed is blobs/")
                    continue
                if not member.isreg() or member.issparse():
                    raise rejected("archive_entry_type_rejected", "only regular files are allowed")
                if name in seen:
                    raise rejected("archive_duplicate_entry", "an entry appears twice")
                seen.add(name)
                total += member.size
                if total > limits.max_total_bytes:
                    raise payload_too_large("archive_too_large", "the members exceed the size limit")
                match = BLOB_ENTRY.match(name)
                if name == MANIFEST and member.size > limits.max_manifest_bytes:
                    raise payload_too_large("archive_too_large", "manifest.json exceeds its size limit")
                if name == SIGNATURE and member.size > MAX_SIGNATURE_BYTES:
                    raise rejected("signature_invalid", "manifest.sig must hold 64 bytes")
                if name not in {MANIFEST, SIGNATURE} and match is None:
                    raise rejected("archive_unexpected_entry", "the bundle holds an entry it may not hold")
                source = tar.extractfile(member)
                if source is None:  # pragma: no cover - regular members always have a file object
                    raise rejected("archive_invalid", "unreadable member")
                staged = _copy(source, staging / f"member-{count:05d}", member.size)
                if name == MANIFEST:
                    result.manifest = staged.path.read_bytes()
                elif name == SIGNATURE:
                    result.signature = staged.path.read_bytes()
                else:
                    assert match is not None
                    result.blobs[match.group(1)] = staged
            end_offset = tar.offset
        # tarfile stops silently when the data ends on a header boundary; a complete archive ends
        # with a zero block (end-of-archive marker) where the next header would be.
        with archive.open("rb") as raw:
            raw.seek(end_offset)
            marker = raw.read(512)
        if len(marker) != 512 or marker.count(0) != 512:
            raise rejected("archive_invalid", "truncated archive: no end-of-archive marker")
    except (tarfile.TarError, EOFError, UnicodeError) as exc:
        raise rejected("archive_invalid", "not a readable uncompressed tar archive") from exc
    return result
