"""Independent verification of a signed case bundle.

Implements the nine steps of ``contracts/specs/case-bundle.md``, section 6, **in order**,
stopping at the first failure, with the contract's error codes (those of
``shadow-reported.cases[].error``). Before the signature is verified (step 4) the only
manifest value used is ``signing.key_id``, to select a key from the trust store (plus the
``bundle_format`` check of step 2, which the contract places before it).

Beyond the contract, ``verify`` reports as warnings (it does not fail on them) files in
``blobs/`` that the manifest does not list and unexpected entries at the top of the bundle.
Symbolic links and other non-regular files where a bundle file is expected are failures.
"""

from __future__ import annotations

import os
import stat
from collections.abc import Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import numpy as np

from .blobs import DTYPES, sha256_hex
from .contracts import StrictJsonError, schema_errors, strict_json_loads
from .keys import TrustedKey
from .manifest_checks import group_a_errors, group_b_errors

__all__ = [
    "DEFAULT_MAX_BLOB_BYTES",
    "DEFAULT_MAX_BUNDLE_BYTES",
    "DEFAULT_MAX_MANIFEST_BYTES",
    "VerifyReport",
    "verify_bundle",
]

#: Provisional limits (design values, same as the edge loader's defaults).
DEFAULT_MAX_MANIFEST_BYTES = 64 * 1024 * 1024
DEFAULT_MAX_BLOB_BYTES = 1024 * 1024 * 1024
DEFAULT_MAX_BUNDLE_BYTES = 4 * 1024 * 1024 * 1024

_STEP_NAMES = {
    1: "manifest.json is strict JSON",
    2: "bundle_format = 1",
    3: "signing.key_id is in the trust store",
    4: "manifest.sig verifies over the exact manifest bytes",
    5: "manifest_sha256 is the expected one",
    6: "manifest validates against case-manifest.schema.json",
    7: "cross constraints of the manifest (group A)",
    8: "every blob exists with its byte_length and sha256",
    9: "content of the blobs (group B)",
}


@dataclass
class VerifyReport:
    """Result of :func:`verify_bundle`."""

    ok: bool = False
    failed_step: int | None = None
    code: str | None = None
    details: list[str] = field(default_factory=list)
    passed_steps: list[int] = field(default_factory=list)
    skipped_steps: list[int] = field(default_factory=list)
    warnings: list[str] = field(default_factory=list)
    manifest_sha256: str | None = None
    key_id: str | None = None

    def to_json(self) -> dict[str, Any]:
        """JSON-ready form (no coordinate values or other case content)."""
        return {
            "ok": self.ok,
            "failed_step": self.failed_step,
            "failed_check": _STEP_NAMES.get(self.failed_step) if self.failed_step else None,
            "code": self.code,
            "details": self.details,
            "passed_steps": self.passed_steps,
            "skipped_steps": self.skipped_steps,
            "warnings": self.warnings,
            "manifest_sha256": self.manifest_sha256,
            "key_id": self.key_id,
        }


class _StepFailedError(Exception):
    def __init__(self, step: int, code: str, *details: str) -> None:
        super().__init__(code)
        self.step = step
        self.code = code
        self.details = list(details)


def _regular_file(path: Path, step: int, code: str, what: str) -> os.stat_result:
    try:
        st = os.lstat(path)
    except FileNotFoundError as exc:
        raise _StepFailedError(step, code, f"{what} is missing") from exc
    if stat.S_ISLNK(st.st_mode):
        raise _StepFailedError(step, code, f"{what} is a symbolic link")
    if not stat.S_ISREG(st.st_mode):
        raise _StepFailedError(step, code, f"{what} is not a regular file")
    return st


def verify_bundle(
    bundle_dir: Path,
    trust_store: Mapping[str, TrustedKey],
    *,
    expected_manifest_sha256: str | None = None,
    max_manifest_bytes: int = DEFAULT_MAX_MANIFEST_BYTES,
    max_blob_bytes: int = DEFAULT_MAX_BLOB_BYTES,
    max_bundle_bytes: int = DEFAULT_MAX_BUNDLE_BYTES,
) -> VerifyReport:
    """Verify ``bundle_dir`` against ``trust_store`` (key_id -> key with usage ``bundle``)."""
    report = VerifyReport()
    try:
        _verify(bundle_dir, trust_store, expected_manifest_sha256, max_manifest_bytes,
                max_blob_bytes, max_bundle_bytes, report)
    except _StepFailedError as fail:
        report.ok = False
        report.failed_step = fail.step
        report.code = fail.code
        report.details = fail.details
        return report
    report.ok = True
    return report


def _verify(
    bundle_dir: Path,
    trust_store: Mapping[str, TrustedKey],
    expected_sha: str | None,
    max_manifest: int,
    max_blob: int,
    max_total: int,
    report: VerifyReport,
) -> None:
    # Step 1: manifest.json is UTF-8 without BOM, strict JSON, an object.
    st = _regular_file(bundle_dir / "manifest.json", 1, "manifest_invalid", "manifest.json")
    if st.st_size > max_manifest:
        raise _StepFailedError(1, "manifest_invalid", "manifest.json is larger than the limit")
    manifest_bytes = (bundle_dir / "manifest.json").read_bytes()
    report.manifest_sha256 = sha256_hex(manifest_bytes)
    try:
        manifest: Any = strict_json_loads(manifest_bytes)
    except StrictJsonError as exc:
        raise _StepFailedError(1, "manifest_invalid", f"manifest.json: {exc}") from exc
    if not isinstance(manifest, dict):
        raise _StepFailedError(1, "manifest_invalid", "manifest.json is not a JSON object")
    report.passed_steps.append(1)

    # Step 2: bundle_format.
    fmt = manifest.get("bundle_format")
    if type(fmt) is not int or fmt != 1:
        raise _StepFailedError(2, "unsupported_format", "bundle_format is not 1")
    report.passed_steps.append(2)

    # Step 3: key lookup (the only manifest value used before the signature). A key without
    # the usage 'bundle' is treated as unknown (signed-documents.md, section 4).
    signing = manifest.get("signing")
    key_id = signing.get("key_id") if isinstance(signing, dict) else None
    if not isinstance(key_id, str) or key_id not in trust_store:
        raise _StepFailedError(3, "unknown_key", "signing.key_id is not in the trust store")
    if "bundle" not in trust_store[key_id].usages:
        raise _StepFailedError(3, "unknown_key",
                               "the key of signing.key_id does not have the usage 'bundle'")
    report.key_id = key_id
    report.passed_steps.append(3)

    # Step 4: detached signature over the exact bytes.
    sig_st = _regular_file(bundle_dir / "manifest.sig", 4, "signature_invalid", "manifest.sig")
    if sig_st.st_size != 64:
        raise _StepFailedError(4, "signature_invalid", "manifest.sig is not 64 bytes")
    signature = (bundle_dir / "manifest.sig").read_bytes()
    if not trust_store[key_id].verify(signature, manifest_bytes):
        raise _StepFailedError(4, "signature_invalid", "the signature does not verify")
    report.passed_steps.append(4)

    # Step 5: expected manifest hash.
    if expected_sha is None:
        report.skipped_steps.append(5)
    elif report.manifest_sha256 != expected_sha.lower():
        raise _StepFailedError(5, "hash_mismatch",
                               "manifest_sha256 differs from the expected value")
    else:
        report.passed_steps.append(5)

    # Step 6: schema.
    errors = schema_errors("case-manifest", manifest)
    if errors:
        raise _StepFailedError(6, "manifest_invalid", *errors[:50])
    report.passed_steps.append(6)

    # Step 7: group A.
    errors = group_a_errors(manifest)
    if errors:
        raise _StepFailedError(7, "manifest_invalid", *errors[:50])
    report.passed_steps.append(7)

    # Step 8: blobs exist, sizes and hashes.
    blobs: dict[str, Any] = manifest["blobs"]
    blobs_dir = bundle_dir / "blobs"
    try:
        bst = os.lstat(blobs_dir)
    except FileNotFoundError as exc:
        raise _StepFailedError(8, "hash_mismatch", "blobs/ is missing") from exc
    if not stat.S_ISDIR(bst.st_mode):
        raise _StepFailedError(8, "hash_mismatch", "blobs/ is not a directory (or is a link)")
    total = sum(int(b["byte_length"]) for b in blobs.values())
    if total > max_total:
        raise _StepFailedError(8, "hash_mismatch", "the blobs exceed the bundle size limit")
    contents: dict[str, bytes] = {}
    for name in sorted(blobs):
        blob = blobs[name]
        what = f"blob {name!r}"
        bst = _regular_file(bundle_dir / blob["path"], 8, "hash_mismatch", what)
        if bst.st_size != blob["byte_length"]:
            raise _StepFailedError(8, "hash_mismatch", f"{what}: size differs from byte_length")
        if bst.st_size > max_blob:
            raise _StepFailedError(8, "hash_mismatch", f"{what}: larger than the blob size limit")
        data = (bundle_dir / blob["path"]).read_bytes()
        if len(data) != blob["byte_length"] or sha256_hex(data) != blob["sha256"]:
            raise _StepFailedError(8, "hash_mismatch", f"{what}: SHA-256 differs from the manifest")
        contents[name] = data
    report.passed_steps.append(8)

    # Step 9: group B.
    arrays = {
        name: np.frombuffer(contents[name], dtype=DTYPES[b["dtype"]]).reshape(b["shape"])
        for name, b in blobs.items()
    }
    errors = group_b_errors(manifest, arrays)
    if errors:
        raise _StepFailedError(9, "manifest_invalid", *errors[:50])
    report.passed_steps.append(9)

    # Warnings (pipeline only): unlisted files and unexpected top-level entries.
    listed = {Path(b["path"]).name for b in blobs.values()}
    for entry in sorted(os.listdir(blobs_dir)):
        if entry not in listed:
            report.warnings.append(f"blobs/{entry} is not listed in the manifest")
    for entry in sorted(os.listdir(bundle_dir)):
        if entry not in {"manifest.json", "manifest.sig", "blobs"}:
            report.warnings.append(f"unexpected entry {entry!r} at the top of the bundle")
