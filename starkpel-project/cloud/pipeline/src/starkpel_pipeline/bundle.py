"""Unsigned bundle drafts and signed case bundles (``contracts/specs/case-bundle.md``).

Unsigned draft (pipeline-internal format, written by ``phantom``, read by ``bundle``)::

    <draft>/bundle-draft.json   draft_format = 1, "manifest" (every manifest member except
                                created_at, blobs and signing), "blobs" (name -> dtype, shape),
                                optional "generator_parameters" (kept for traceability only)
    <draft>/blobs/<name>.bin    raw little-endian arrays

Signed bundle (contract)::

    <bundle>/manifest.json      UTF-8, no BOM, deterministic serialisation, trailing newline
    <bundle>/manifest.sig       64-byte Ed25519 signature over the exact manifest bytes
    <bundle>/blobs/<name>.bin
"""

from __future__ import annotations

import datetime as dt
import math
import os
import re
import stat
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import numpy as np
import numpy.typing as npt

from .blobs import DTYPES, BlobDtype, blob_bytes, sha256_hex
from .contracts import StrictJsonError, dump_json_bytes, schema_errors, strict_json_loads
from .fsutil import is_within, staged_output_dir, write_bytes_new
from .keys import load_private_key
from .manifest_checks import group_a_errors, group_b_errors

__all__ = [
    "DRAFT_FILE",
    "MANIFEST_ORDER",
    "BundleBuildError",
    "BundleResult",
    "build_bundle",
    "format_created_at",
    "parse_rfc3339_utc",
    "write_draft",
]

DRAFT_FILE = "bundle-draft.json"
_BLOB_NAME = re.compile(r"[a-z0-9][a-z0-9_.-]{0,63}")
_RFC3339_UTC = re.compile(
    r"([0-9]{4})-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])T([01][0-9]|2[0-3]):([0-5][0-9]):"
    r"([0-5][0-9])(\.[0-9]{1,9})?Z"
)

#: Emitters write at most this many fractional second digits (coordinate-frames.md, sec. 1).
_MAX_EMITTED_FRACTION_DIGITS = 6

#: Member order of the written manifest.
MANIFEST_ORDER = (
    "bundle_format", "case_id", "case_version", "title", "created_at", "synthetic", "source",
    "deid_attestation", "units", "anatomy", "sim_region", "landmarks", "procedure_template",
    "blobs", "signing",
)
_DRAFT_MEMBERS = frozenset(MANIFEST_ORDER) - {"created_at", "blobs", "signing"}


class BundleBuildError(RuntimeError):
    """The draft cannot be bundled; nothing was signed or written."""


@dataclass(frozen=True)
class BundleResult:
    """Outcome of :func:`build_bundle`."""

    out_dir: Path
    manifest_sha256: str
    key_id: str
    case_id: str
    case_version: int


def parse_rfc3339_utc(value: str) -> dt.datetime:
    """Parse ``common.rfc3339_utc`` and reject dates that do not exist in the calendar."""
    m = _RFC3339_UTC.fullmatch(value)
    if m is None:
        raise ValueError("timestamp must be RFC 3339 UTC like 2026-01-15T14:30:00Z")
    year, month, day, hour, minute, second = (int(m.group(k)) for k in range(1, 7))
    frac = m.group(7) or ""
    micro = int((frac[1:] + "000000")[:6]) if frac else 0
    try:
        return dt.datetime(year, month, day, hour, minute, second, micro, tzinfo=dt.UTC)
    except ValueError as exc:
        raise ValueError(f"timestamp is not a real calendar date and time: {exc}") from exc


def format_created_at(moment: dt.datetime) -> str:
    """RFC 3339 UTC with whole seconds and the ``Z`` suffix."""
    return moment.astimezone(dt.UTC).strftime("%Y-%m-%dT%H:%M:%SZ")


def _compose_and_check(
    manifest_part: Mapping[str, Any],
    blobs_entry: Mapping[str, Any],
    arrays: Mapping[str, npt.NDArray[np.generic]],
    created_at: str,
    key_id: str,
    consequence: str,
) -> dict[str, Any]:
    """Assemble the manifest in :data:`MANIFEST_ORDER` and run the schema, group A and group
    B checks; raise :class:`BundleBuildError` (mentioning ``consequence``) on failure."""
    full = dict(manifest_part)
    full["created_at"] = created_at
    full["blobs"] = dict(blobs_entry)
    full["signing"] = {"key_id": key_id, "algorithm": "ed25519"}
    missing = [k for k in MANIFEST_ORDER if k not in full]
    if missing:
        raise BundleBuildError(f"draft manifest lacks members {missing}; {consequence}")
    manifest = {k: full[k] for k in MANIFEST_ORDER}
    errors = schema_errors("case-manifest", manifest)
    if errors:
        raise BundleBuildError(
            f"manifest does not validate against case-manifest.schema.json; {consequence}:\n  "
            + "\n  ".join(errors[:20])
        )
    errors = group_a_errors(manifest)
    if errors:
        raise BundleBuildError(
            f"manifest cross constraints fail; {consequence}:\n  " + "\n  ".join(errors[:20])
        )
    errors = group_b_errors(manifest, arrays)
    if errors:
        raise BundleBuildError(
            f"blob contents fail; {consequence}:\n  " + "\n  ".join(errors[:20])
        )
    return manifest


def write_draft(
    out_dir: Path,
    manifest_part: Mapping[str, Any],
    blobs: Mapping[str, tuple[BlobDtype, npt.NDArray[np.generic]]],
    generator_parameters: Mapping[str, Any] | None = None,
) -> None:
    """Write an unsigned draft into ``out_dir`` (all-or-nothing; ``out_dir`` must not exist
    or be empty)."""
    unknown = set(manifest_part) - _DRAFT_MEMBERS
    if unknown:
        raise BundleBuildError(f"draft manifest has unexpected members: {sorted(unknown)}")
    draft: dict[str, Any] = {
        "draft_format": 1,
        "note": "Unsigned case bundle draft. Sign it with 'starkpel-pipeline bundle'.",
        "manifest": dict(manifest_part),
        "blobs": {
            name: {"dtype": dtype, "shape": [int(x) for x in np.asarray(arr).shape]}
            for name, (dtype, arr) in blobs.items()
        },
    }
    if generator_parameters is not None:
        draft["generator_parameters"] = dict(generator_parameters)
    # Check the draft as the manifest it will become (placeholder date and key id), so that
    # an invalid draft is never written.
    encoded = {name: blob_bytes(arr, dtype) for name, (dtype, arr) in blobs.items()}
    entry = {
        name: {
            "path": f"blobs/{name}.bin",
            "dtype": dtype,
            "shape": [int(x) for x in np.asarray(arr).shape],
            "byte_length": len(encoded[name]),
            "sha256": sha256_hex(encoded[name]),
        }
        for name, (dtype, arr) in blobs.items()
    }
    decoded = {
        name: np.frombuffer(encoded[name], dtype=DTYPES[dtype]).reshape(entry[name]["shape"])
        for name, (dtype, _) in blobs.items()
    }
    _compose_and_check(manifest_part, entry, decoded, "1970-01-01T00:00:00Z", "unsigned-draft",
                       "draft not written")
    with staged_output_dir(out_dir) as stage:
        (stage / "blobs").mkdir()
        for name in blobs:
            if not _BLOB_NAME.fullmatch(name):
                raise BundleBuildError(f"invalid blob name {name!r}")
            write_bytes_new(stage / "blobs" / f"{name}.bin", encoded[name])
        write_bytes_new(stage / DRAFT_FILE, dump_json_bytes(draft))


def _read_regular(path: Path, what: str) -> bytes:
    try:
        st = os.lstat(path)
    except FileNotFoundError as exc:
        raise BundleBuildError(f"{what} is missing") from exc
    if not stat.S_ISREG(st.st_mode):
        raise BundleBuildError(f"{what} is not a regular file")
    return path.read_bytes()


def _load_draft(draft_dir: Path) -> tuple[dict[str, Any], dict[str, dict[str, Any]]]:
    try:
        draft = strict_json_loads(_read_regular(draft_dir / DRAFT_FILE, DRAFT_FILE))
    except StrictJsonError as exc:
        raise BundleBuildError(f"{DRAFT_FILE} is not strict JSON: {exc}") from exc
    if not isinstance(draft, dict) or draft.get("draft_format") != 1:
        raise BundleBuildError(f"{DRAFT_FILE}: draft_format must be 1")
    manifest_part = draft.get("manifest")
    blob_specs = draft.get("blobs")
    if not isinstance(manifest_part, dict) or not isinstance(blob_specs, dict):
        raise BundleBuildError(f"{DRAFT_FILE} needs objects 'manifest' and 'blobs'")
    unknown = set(manifest_part) - _DRAFT_MEMBERS
    if unknown:
        raise BundleBuildError(f"draft manifest has unexpected members: {sorted(unknown)}")
    for name, spec in blob_specs.items():
        if not _BLOB_NAME.fullmatch(name):
            raise BundleBuildError(f"invalid blob name {name!r}")
        if (
            not isinstance(spec, dict)
            or spec.get("dtype") not in DTYPES
            or not isinstance(spec.get("shape"), list)
            or not all(isinstance(x, int) and not isinstance(x, bool) and x >= 0
                       for x in spec["shape"])
            or not 1 <= len(spec["shape"]) <= 3
        ):
            raise BundleBuildError(f"draft blob {name!r} needs dtype f32|u32 and a shape")
    return manifest_part, blob_specs


def build_bundle(
    draft_dir: Path,
    private_key_path: Path,
    out_dir: Path,
    created_at: str | None = None,
) -> BundleResult:
    """Sign a draft into a bundle.

    Computes sizes and SHA-256 of the blobs, writes ``manifest.json`` (validated against the
    contract schema and the cross constraints, and with every blob's content checked, before
    anything is signed), signs its exact bytes and writes ``manifest.sig``. Nothing is
    written if any check fails.
    """
    if is_within(out_dir, draft_dir) or is_within(draft_dir, out_dir):
        raise BundleBuildError("output and draft directories must not contain each other")
    key, key_id = load_private_key(private_key_path)
    manifest_part, blob_specs = _load_draft(draft_dir)

    if created_at is None:
        created_at = format_created_at(dt.datetime.now(dt.UTC))
    else:
        try:
            parse_rfc3339_utc(created_at)
        except ValueError as exc:
            raise BundleBuildError(f"created_at: {exc}") from exc
        fraction = created_at[19:-1]  # '' or '.ddd...' (the pattern has been checked)
        if len(fraction) > 1 + _MAX_EMITTED_FRACTION_DIGITS:
            # coordinate-frames.md, section 1: emitters write at most 6 fractional digits.
            raise BundleBuildError(
                f"created_at: at most {_MAX_EMITTED_FRACTION_DIGITS} fractional digits"
            )

    blob_data: dict[str, bytes] = {}
    blobs_entry: dict[str, Any] = {}
    for name in sorted(blob_specs):
        spec = blob_specs[name]
        data = _read_regular(draft_dir / "blobs" / f"{name}.bin", f"blob {name!r}")
        expected = 4 * math.prod(spec["shape"])
        if len(data) != expected:
            raise BundleBuildError(
                f"blob {name!r} has {len(data)} bytes; its shape needs {expected}"
            )
        blob_data[name] = data
        blobs_entry[name] = {
            "path": f"blobs/{name}.bin",
            "dtype": spec["dtype"],
            "shape": list(spec["shape"]),
            "byte_length": len(data),
            "sha256": sha256_hex(data),
        }

    arrays = {
        name: np.frombuffer(blob_data[name], dtype=DTYPES[spec["dtype"]]).reshape(spec["shape"])
        for name, spec in blobs_entry.items()
    }
    manifest = _compose_and_check(manifest_part, blobs_entry, arrays, created_at, key_id,
                                  "not signed")
    manifest_bytes = dump_json_bytes(manifest)
    signature = key.sign(manifest_bytes)
    with staged_output_dir(out_dir) as stage:
        (stage / "blobs").mkdir()
        for name, data in blob_data.items():
            write_bytes_new(stage / "blobs" / f"{name}.bin", data)
        write_bytes_new(stage / "manifest.json", manifest_bytes)
        write_bytes_new(stage / "manifest.sig", signature)
    return BundleResult(
        out_dir=out_dir,
        manifest_sha256=sha256_hex(manifest_bytes),
        key_id=key_id,
        case_id=manifest["case_id"],
        case_version=manifest["case_version"],
    )
