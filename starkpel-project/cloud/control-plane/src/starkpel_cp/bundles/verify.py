"""Verification of a staged bundle, in the order of ``contracts/specs/case-bundle.md`` section 6,
with the differences of the cloud (``docs/09-nube.md`` section 4.1):

1. ``manifest.json`` strict JSON object ............................. ``manifest_invalid``
2. ``bundle_format`` = 1 ............................................ ``unsupported_format``
3. ``signing.key_id`` registered **in the caller's tenant** ......... ``unknown_key``
   the key is revoked ............................................... ``key_revoked``
4. ``manifest.sig`` is 64 bytes and verifies ........................ ``signature_invalid``
   (step 5 of the contract, an expected ``manifest_sha256``, does not apply to an upload)
5. attestation present when ``source.kind`` is ``deidentified_study``  ``deid_attestation_missing``
6. schema ``case-manifest`` ......................................... ``manifest_invalid``
7. cross constraints, group A ....................................... ``manifest_invalid``
8. archive entries all declared ..................................... ``archive_unexpected_entry``
   every blob exists, has ``byte_length`` bytes and its SHA-256 ..... ``hash_mismatch``
9. blob contents, group B ........................................... ``manifest_invalid``

Before the signature verifies, the only manifest value used is ``signing.key_id``.
"""

from __future__ import annotations

import hashlib
import math
import re
from collections.abc import Callable, Iterable
from dataclasses import dataclass
from typing import Any

import numpy as np

from ..contracts import ContractSchemas, StrictJsonError, strict_json_loads
from ..crypto import ed25519_verify
from .archive import StagedArchive, StagedBlob, rejected

_KEY_ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._:-]{0,63}\Z")


@dataclass(frozen=True)
class KeyRecord:
    key_id: str
    public_key: bytes
    active: bool


@dataclass(frozen=True)
class VerifiedBundle:
    manifest: dict[str, Any]
    manifest_bytes: bytes
    manifest_sha256: str
    signature: bytes
    key_id: str
    blobs: dict[str, StagedBlob]


def _invalid(detail: str) -> Exception:
    return rejected("manifest_invalid", detail)


def verify_bundle(staged: StagedArchive, lookup: Callable[[str], KeyRecord | None],
                  schemas: ContractSchemas) -> VerifiedBundle:
    # 1. manifest present, strict JSON, an object
    if staged.manifest is None:
        raise _invalid("manifest.json is missing")
    try:
        manifest = strict_json_loads(staged.manifest)
    except StrictJsonError as exc:
        raise _invalid(f"manifest.json is not strict JSON ({exc})") from exc
    if not isinstance(manifest, dict):
        raise _invalid("manifest.json is not a JSON object")
    # 2. format
    if manifest.get("bundle_format") != 1 or type(manifest.get("bundle_format")) is not int:
        raise rejected("unsupported_format", "bundle_format is not 1")
    # 3. key of this tenant, active
    signing = manifest.get("signing")
    key_id = signing.get("key_id") if isinstance(signing, dict) else None
    if not isinstance(key_id, str) or not _KEY_ID.match(key_id):
        raise rejected("unknown_key", "signing.key_id does not name a key")
    key = lookup(key_id)
    if key is None:
        raise rejected("unknown_key", "the signing key is not registered in this tenant")
    if not key.active:
        raise rejected("key_revoked", "the signing key is revoked")
    # 4. signature over the exact bytes
    if staged.signature is None or len(staged.signature) != 64:
        raise rejected("signature_invalid", "manifest.sig must hold exactly 64 bytes")
    if not ed25519_verify(key.public_key, staged.manifest, staged.signature):
        raise rejected("signature_invalid", "the signature does not verify")
    # 5. attestation of a de-identified study
    source = manifest.get("source")
    if isinstance(source, dict) and source.get("kind") == "deidentified_study" and not isinstance(
        manifest.get("deid_attestation"), dict
    ):
        raise rejected("deid_attestation_missing", "a de-identified study bundle must carry its attestation")
    # 6. schema
    issue = schemas.first_issue("case-manifest", manifest)
    if issue is not None:
        raise rejected("manifest_invalid", issue.describe())
    # 7. group A
    problem = group_a_problem(manifest)
    if problem is not None:
        raise _invalid(problem)
    # 8. entries and blobs
    declared = set(manifest["blobs"])
    if set(staged.blobs) - declared:
        raise rejected("archive_unexpected_entry", "the archive holds blobs the manifest does not declare")
    for name in sorted(declared):
        descriptor = manifest["blobs"][name]
        blob = staged.blobs.get(name)
        if blob is None:
            raise rejected("hash_mismatch", f"blob '{name}' is missing")
        if blob.size != descriptor["byte_length"] or blob.sha256 != descriptor["sha256"]:
            raise rejected("hash_mismatch", f"blob '{name}' does not match its size or SHA-256")
    # 9. group B
    problem = group_b_problem(manifest, staged.blobs)
    if problem is not None:
        raise _invalid(problem)
    return VerifiedBundle(manifest=manifest, manifest_bytes=staged.manifest,
                          manifest_sha256=hashlib.sha256(staged.manifest).hexdigest(), signature=staged.signature,
                          key_id=key_id, blobs=dict(staged.blobs))


# --- group A: constraints on the manifest alone ---------------------------------------------


def _duplicate(ids: Iterable[str]) -> str | None:
    seen: set[str] = set()
    for value in ids:
        if value in seen:
            return value
        seen.add(value)
    return None


def _expected_blobs(manifest: dict[str, Any]) -> list[tuple[str, str, int, int | None, int | None, str]]:
    """(blob name, dtype, ndim, last dim, first dim, role) of every reference, in manifest order."""
    phase_count = manifest["anatomy"]["cycle"]["phase_count"]
    refs: list[tuple[str, str, int, int | None, int | None, str]] = []
    for surface in manifest["anatomy"]["surfaces"]:
        refs.append((surface["positions"], "f32", 3, 3, phase_count, "positions"))
        refs.append((surface["indices"], "u32", 2, 3, None, "indices"))
    sim = manifest["sim_region"]
    if sim is not None:
        refs.append((sim["nodes"], "f32", 2, 3, None, "nodes"))
        refs.append((sim["tetrahedra"], "u32", 2, 4, None, "tetrahedra"))
        refs.append((sim["fixed_nodes"], "u32", 1, None, None, "fixed_nodes"))
    return refs


def group_a_problem(manifest: dict[str, Any]) -> str | None:
    """First violated cross constraint of section 7, group A, or None."""
    blobs: dict[str, Any] = manifest["blobs"]
    refs = _expected_blobs(manifest)
    roles: dict[str, tuple[str, int, int | None, int | None, str]] = {}
    for name, dtype, ndim, last, first, role in refs:
        if name not in blobs:
            return f"blob '{name}' is referenced but not declared in blobs"
        spec = (dtype, ndim, last, first, role)
        if roles.setdefault(name, spec) != spec:
            return f"blob '{name}' is referenced with two different roles"
    for name, blob in blobs.items():
        if name not in roles:
            return f"blob '{name}' is declared but not referenced"
        if blob["path"] != f"blobs/{name}.bin":
            return f"blob '{name}': path must be blobs/{name}.bin"
        if blob["byte_length"] != 4 * math.prod(blob["shape"]):
            return f"blob '{name}': byte_length is not 4 x product(shape)"
        dtype, ndim, last, first, role = roles[name]
        shape = blob["shape"]
        if blob["dtype"] != dtype or len(shape) != ndim:
            return f"blob '{name}': dtype or number of dimensions does not fit its role ({role})"
        if (last is not None and shape[-1] != last) or (first is not None and shape[0] != first):
            return f"blob '{name}': shape does not fit its role ({role})"
    template = manifest["procedure_template"]
    lists = {
        "anatomy.surfaces": manifest["anatomy"]["surfaces"],
        "landmarks": manifest["landmarks"],
        "views": template["views"],
        "steps": template["steps"],
        "measurement_definitions": template["measurement_definitions"],
        "annotation_vocabulary": template["annotation_vocabulary"],
        "plan_approaches": template["plan_approaches"],
    }
    for label, items in lists.items():
        if (dup := _duplicate(item["id"] for item in items)) is not None:
            return f"{label}: id '{dup}' is repeated"
    phase_count = manifest["anatomy"]["cycle"]["phase_count"]
    labels = manifest["anatomy"]["cycle"]["phase_labels"]
    if any(label["phase_index"] >= phase_count for label in labels):
        return "phase_labels: phase_index out of range"
    if _duplicate(str(label["phase_index"]) for label in labels) is not None:
        return "phase_labels: phase_index repeated"
    sim = manifest["sim_region"]
    recommended = template["rehearsal"]["recommended_phase_index"]
    if recommended >= phase_count:
        return "rehearsal.recommended_phase_index out of range"
    surface_ids = {s["id"] for s in manifest["anatomy"]["surfaces"]}
    if sim is not None:
        if sim["rest_phase_index"] >= phase_count:
            return "sim_region.rest_phase_index out of range"
        if recommended != sim["rest_phase_index"]:
            return "rehearsal.recommended_phase_index must equal sim_region.rest_phase_index"
        if not set(sim["replaces_surfaces"]) <= surface_ids:
            return "sim_region.replaces_surfaces names an unknown surface"
    view_ids = {v["id"] for v in template["views"]}
    if template["default_view"] is not None and template["default_view"] not in view_ids:
        return "procedure_template.default_view names an unknown view"
    landmark_ids = {lm["id"] for lm in manifest["landmarks"]}
    for definition in template["measurement_definitions"]:
        to_landmark = definition["kind"] == "distance_to_landmark"
        landmark_id = definition["landmark_id"]
        if (landmark_id is not None) != to_landmark:
            return f"measurement_definitions '{definition['id']}': landmark_id iff distance_to_landmark"
        if landmark_id is not None and landmark_id not in landmark_ids:
            return f"measurement_definitions '{definition['id']}': unknown landmark"
    tools = set(template["tools_enabled"])
    for step in template["steps"]:
        if step["tool"] not in tools:
            return f"steps '{step['id']}': tool is not in tools_enabled"
    return None


# --- group B: constraints on blob contents --------------------------------------------------


def _array(blob: StagedBlob, dtype: str, shape: list[int]) -> np.ndarray:
    data = np.fromfile(blob.path, dtype="<f4" if dtype == "f32" else "<u4")
    return data.reshape(shape)


def group_b_problem(manifest: dict[str, Any], staged: dict[str, StagedBlob]) -> str | None:
    """First violated constraint of section 7, group B, or None (blobs already match their hashes)."""
    blobs = manifest["blobs"]

    def load(name: str) -> np.ndarray:
        return _array(staged[name], blobs[name]["dtype"], blobs[name]["shape"])

    for name in sorted(blobs):
        if blobs[name]["dtype"] == "f32" and not bool(np.isfinite(load(name)).all()):
            return f"blob '{name}' holds a non-finite value"
    for surface in manifest["anatomy"]["surfaces"]:
        vertex_count = blobs[surface["positions"]]["shape"][1]
        triangles = load(surface["indices"]).astype(np.int64)
        if triangles.size and int(triangles.max()) >= vertex_count:
            return f"surface '{surface['id']}': triangle index out of range"
        a, b, c = triangles[:, 0], triangles[:, 1], triangles[:, 2]
        if bool(((a == b) | (b == c) | (a == c)).any()):
            return f"surface '{surface['id']}': a triangle repeats a vertex"
    sim = manifest["sim_region"]
    if sim is None:
        return None
    nodes = load(sim["nodes"]).astype(np.float64)
    node_count = nodes.shape[0]
    tets = load(sim["tetrahedra"]).astype(np.int64)
    fixed = load(sim["fixed_nodes"]).astype(np.int64)
    if (tets.size and int(tets.max()) >= node_count) or (fixed.size and int(fixed.max()) >= node_count):
        return "sim_region: node index out of range"
    if fixed.size > 1 and not bool((np.diff(fixed) > 0).all()):
        return "sim_region.fixed_nodes is not strictly increasing"
    if tets.size:
        cols = [tets[:, i] for i in range(4)]
        for i in range(4):
            for j in range(i + 1, 4):
                if bool((cols[i] == cols[j]).any()):
                    return "sim_region: a tetrahedron repeats a node"
        pa, pb, pc, pd = (nodes[col] for col in cols)
        orientation = np.einsum("ij,ij->i", np.cross(pb - pa, pc - pa), pd - pa)
        if not bool((orientation > 0).all()):
            return "sim_region: a tetrahedron is not positively oriented"
    return None
