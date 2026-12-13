"""Constraints of a case manifest that the JSON Schema cannot express.

``contracts/specs/case-bundle.md``, section 7: group A (manifest only) and group B (content of
the blobs). Both ``bundle`` (before signing) and ``verify`` use these functions. Messages
name fields and blob names only; they never include coordinate values.
"""

from __future__ import annotations

import math
from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from typing import Any

import numpy as np
import numpy.typing as npt

from .geometry import tet_signed_volume6

__all__ = ["BlobRole", "blob_roles", "group_a_errors", "group_b_errors"]


@dataclass(frozen=True)
class BlobRole:
    """Where a blob is referenced and what dtype / rank it must have there."""

    where: str
    dtype: str
    rank: int
    last_dim: int | None
    first_dim: int | None = None


def blob_roles(manifest: Mapping[str, Any]) -> dict[str, list[BlobRole]]:
    """Map blob name -> the roles in which the manifest references it."""
    roles: dict[str, list[BlobRole]] = {}
    phase_count = manifest["anatomy"]["cycle"]["phase_count"]
    for k, surface in enumerate(manifest["anatomy"]["surfaces"]):
        roles.setdefault(surface["positions"], []).append(
            BlobRole(f"anatomy.surfaces[{k}].positions", "f32", 3, 3, phase_count)
        )
        roles.setdefault(surface["indices"], []).append(
            BlobRole(f"anatomy.surfaces[{k}].indices", "u32", 2, 3)
        )
    sim = manifest.get("sim_region")
    if sim is not None:
        roles.setdefault(sim["nodes"], []).append(BlobRole("sim_region.nodes", "f32", 2, 3))
        roles.setdefault(sim["tetrahedra"], []).append(
            BlobRole("sim_region.tetrahedra", "u32", 2, 4)
        )
        roles.setdefault(sim["fixed_nodes"], []).append(
            BlobRole("sim_region.fixed_nodes", "u32", 1, None)
        )
    return roles


def _duplicates(values: Iterable[Any]) -> list[Any]:
    seen: set[Any] = set()
    dup: list[Any] = []
    for v in values:
        if v in seen and v not in dup:
            dup.append(v)
        seen.add(v)
    return dup


def group_a_errors(manifest: Mapping[str, Any]) -> list[str]:
    """Group A: cross-field constraints of a manifest that already validates against the
    schema. Returns every violation found (empty list if none)."""
    errors: list[str] = []
    blobs: Mapping[str, Any] = manifest["blobs"]
    roles = blob_roles(manifest)

    # A1: referenced blobs exist; every blob is referenced.
    for name in sorted(roles):
        if name not in blobs:
            errors.append(f"A1: blob {name!r} is referenced but missing from 'blobs'")
    for name in sorted(blobs):
        if name not in roles:
            errors.append(f"A1: blob {name!r} is listed in 'blobs' but referenced nowhere")
    # A2, A3: path and byte length.
    for name, blob in sorted(blobs.items()):
        if blob["path"] != f"blobs/{name}.bin":
            errors.append(f"A2: blob {name!r}: path must be 'blobs/{name}.bin'")
        if blob["byte_length"] != 4 * math.prod(blob["shape"]):
            errors.append(f"A3: blob {name!r}: byte_length != 4 x product(shape)")
    # A4: dtype and shape for every role.
    for name, rs in sorted(roles.items()):
        blob = blobs.get(name)
        if blob is None:
            continue
        shape = blob["shape"]
        for role in rs:
            if blob["dtype"] != role.dtype:
                errors.append(f"A4: {role.where}: blob {name!r} must have dtype {role.dtype}")
            if len(shape) != role.rank:
                errors.append(f"A4: {role.where}: blob {name!r} must have {role.rank} dimensions")
                continue
            if role.last_dim is not None and shape[-1] != role.last_dim:
                errors.append(
                    f"A4: {role.where}: blob {name!r} must have last dimension {role.last_dim}"
                )
            if role.first_dim is not None and shape[0] != role.first_dim:
                errors.append(
                    f"A4: {role.where}: blob {name!r} must have first dimension "
                    f"phase_count = {role.first_dim}"
                )

    anatomy = manifest["anatomy"]
    template = manifest["procedure_template"]
    surface_ids = [s["id"] for s in anatomy["surfaces"]]
    landmark_ids = [lm["id"] for lm in manifest["landmarks"]]
    view_ids = [v["id"] for v in template["views"]]
    # A6: unique identifiers.
    for label, values in (
        ("anatomy.surfaces", surface_ids),
        ("landmarks", landmark_ids),
        ("procedure_template.views", view_ids),
        ("procedure_template.steps", [s["id"] for s in template["steps"]]),
        ("procedure_template.measurement_definitions",
         [m["id"] for m in template["measurement_definitions"]]),
        ("procedure_template.annotation_vocabulary",
         [a["id"] for a in template["annotation_vocabulary"]]),
        ("procedure_template.plan_approaches", [a["id"] for a in template["plan_approaches"]]),
    ):
        for dup in _duplicates(values):
            errors.append(f"A6: {label}: id {dup!r} is repeated")
    # A7: phase labels.
    phase_count = anatomy["cycle"]["phase_count"]
    label_indices = [pl["phase_index"] for pl in anatomy["cycle"]["phase_labels"]]
    for idx in label_indices:
        if idx >= phase_count:
            errors.append("A7: anatomy.cycle.phase_labels: phase_index >= phase_count")
    for dup in _duplicates(label_indices):
        errors.append(f"A7: anatomy.cycle.phase_labels: phase_index {dup} is repeated")
    # A8: rest phase and recommended phase.
    sim = manifest["sim_region"]
    recommended = template["rehearsal"]["recommended_phase_index"]
    if recommended >= phase_count:
        errors.append("A8: procedure_template.rehearsal.recommended_phase_index >= phase_count")
    if sim is not None:
        if sim["rest_phase_index"] >= phase_count:
            errors.append("A8: sim_region.rest_phase_index >= phase_count")
        if recommended != sim["rest_phase_index"]:
            errors.append(
                "A8: procedure_template.rehearsal.recommended_phase_index != "
                "sim_region.rest_phase_index"
            )
        # A9: replaced surfaces exist.
        for sid in sim["replaces_surfaces"]:
            if sid not in surface_ids:
                errors.append(f"A9: sim_region.replaces_surfaces names unknown surface {sid!r}")
    # A10: default view.
    if template["default_view"] is not None and template["default_view"] not in view_ids:
        errors.append("A10: procedure_template.default_view names an unknown view")
    # A11: measurement definitions and landmarks.
    for k, md in enumerate(template["measurement_definitions"]):
        wants = md["kind"] == "distance_to_landmark"
        if wants != (md["landmark_id"] is not None):
            errors.append(
                f"A11: measurement_definitions[{k}]: landmark_id must be set if and only if "
                "kind is distance_to_landmark"
            )
        elif wants and md["landmark_id"] not in landmark_ids:
            errors.append(f"A11: measurement_definitions[{k}]: unknown landmark_id")
    # A12: step tools enabled.
    for k, step in enumerate(template["steps"]):
        if step["tool"] not in template["tools_enabled"]:
            errors.append(f"A12: steps[{k}]: tool {step['tool']!r} is not in tools_enabled")
    return errors


def group_b_errors(
    manifest: Mapping[str, Any], arrays: Mapping[str, npt.NDArray[np.generic]]
) -> list[str]:
    """Group B: constraints on blob contents. ``arrays`` maps blob name -> array with the
    manifest's shape (any numeric dtype). Assumes group A passed."""
    errors: list[str] = []
    blobs = manifest["blobs"]
    # B1: finite floats.
    for name in sorted(blobs):
        if blobs[name]["dtype"] == "f32" and not np.all(np.isfinite(arrays[name])):
            errors.append(f"B1: blob {name!r} contains a non-finite value")
    if errors:
        return errors  # later checks need finite positions
    for k, surface in enumerate(manifest["anatomy"]["surfaces"]):
        vertex_count = blobs[surface["positions"]]["shape"][1]
        tri = np.asarray(arrays[surface["indices"]], dtype=np.int64)
        if tri.size and int(tri.max()) >= vertex_count:
            errors.append(f"B2: anatomy.surfaces[{k}]: triangle index >= vertex_count")
        if tri.size and np.any(
            (tri[:, 0] == tri[:, 1]) | (tri[:, 1] == tri[:, 2]) | (tri[:, 0] == tri[:, 2])
        ):
            errors.append(f"B5: anatomy.surfaces[{k}]: a triangle repeats a vertex")
    sim = manifest["sim_region"]
    if sim is not None:
        nodes = np.asarray(arrays[sim["nodes"]], dtype=np.float64)
        tets = np.asarray(arrays[sim["tetrahedra"]], dtype=np.int64)
        fixed = np.asarray(arrays[sim["fixed_nodes"]], dtype=np.int64)
        node_count = len(nodes)
        tets_in_range = True
        if tets.size and int(tets.max()) >= node_count:
            errors.append("B2: sim_region.tetrahedra: node index >= node_count")
            tets_in_range = False
        if fixed.size and int(fixed.max()) >= node_count:
            errors.append("B2: sim_region.fixed_nodes: node index >= node_count")
        if fixed.size > 1 and np.any(np.diff(fixed) <= 0):
            errors.append("B3: sim_region.fixed_nodes is not strictly increasing")
        if tets.size:
            srt = np.sort(tets, axis=1)
            if np.any(srt[:, 1:] == srt[:, :-1]):
                errors.append("B4: sim_region.tetrahedra: a tetrahedron repeats a node")
            elif tets_in_range:
                vol6 = tet_signed_volume6(nodes, tets)
                bad = int(np.count_nonzero(vol6 <= 0.0))
                if bad:
                    errors.append(
                        f"B4: sim_region.tetrahedra: {bad} tetrahedra are not positively oriented"
                    )
    return errors
