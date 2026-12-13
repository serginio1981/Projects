"""Every cross constraint of ``contracts/specs/case-bundle.md`` section 7, one at a time.

Group A is checked on the valid contract examples mutated so that they still validate against
the schema (otherwise the schema, not group A, would reject them). Group B is checked on small
hand-written arrays.
"""

from __future__ import annotations

import copy
import json
from collections.abc import Callable
from typing import Any

import numpy as np
import pytest

from starkpel_pipeline.manifest_checks import group_a_errors, group_b_errors
from support import CONTRACTS_DIR, schema_validator

EXAMPLES = sorted((CONTRACTS_DIR / "examples" / "valid" / "case-manifest").glob("*.json"))


def _example(name: str = "synthetic-phantom.json") -> dict[str, Any]:
    path = CONTRACTS_DIR / "examples" / "valid" / "case-manifest" / name
    doc: dict[str, Any] = json.loads(path.read_text(encoding="utf-8"))
    return doc


@pytest.mark.parametrize("path", EXAMPLES, ids=lambda p: p.name)
def test_valid_contract_examples_pass_group_a(path: Any) -> None:
    doc = json.loads(path.read_text(encoding="utf-8"))
    assert schema_validator("case-manifest").is_valid(doc)
    assert group_a_errors(doc) == []


def _set(path: str, value: Any) -> Callable[[dict[str, Any]], None]:
    def edit(doc: dict[str, Any]) -> None:
        *head, last = path.split(".")
        target: Any = doc
        for part in head:
            target = target[int(part)] if part.isdigit() else target[part]
        target[int(last) if last.isdigit() else last] = value
    return edit


def _drop_blob(doc: dict[str, Any]) -> None:
    del doc["blobs"]["sim_fixed"]


def _extra_blob(doc: dict[str, Any]) -> None:
    doc["blobs"]["unused"] = dict(doc["blobs"]["sim_fixed"], path="blobs/unused.bin")


def _byte_length(doc: dict[str, Any]) -> None:
    doc["blobs"]["sim_nodes"]["byte_length"] += 4


def _dup_id(listing: str) -> Callable[[dict[str, Any]], None]:
    def edit(doc: dict[str, Any]) -> None:
        if listing == "landmarks":
            items = doc["landmarks"]
        elif listing == "surfaces":
            items = doc["anatomy"]["surfaces"]
        else:
            items = doc["procedure_template"][listing]
        items[1]["id"] = items[0]["id"]
    return edit


def _dup_phase_label(doc: dict[str, Any]) -> None:
    labels = doc["anatomy"]["cycle"]["phase_labels"]
    labels[1]["phase_index"] = labels[0]["phase_index"]


def _measure(kind: str, landmark_id: str | None) -> Callable[[dict[str, Any]], None]:
    def edit(doc: dict[str, Any]) -> None:
        md = doc["procedure_template"]["measurement_definitions"]
        md[0]["kind"] = kind
        md[0]["landmark_id"] = landmark_id
    return edit


def _step_tool_not_enabled(doc: dict[str, Any]) -> None:
    template = doc["procedure_template"]
    template["tools_enabled"].remove(template["steps"][2]["tool"])


GROUP_A_CASES: dict[str, tuple[Callable[[dict[str, Any]], None], str]] = {
    "A1_referenced_blob_missing": (_drop_blob, "A1: blob 'sim_fixed' is referenced"),
    "A1_unreferenced_blob": (_extra_blob, "A1: blob 'unused' is listed"),
    "A2_path": (_set("blobs.sim_nodes.path", "blobs/other.bin"), "A2: blob 'sim_nodes'"),
    "A3_byte_length": (_byte_length, "A3: blob 'sim_nodes'"),
    "A4_dtype": (_set("blobs.lv_endo_positions.dtype", "u32"),
                 "A4: anatomy.surfaces[0].positions"),
    "A4_rank": (_set("blobs.sim_tets.shape", [8832]), "A4: sim_region.tetrahedra"),
    "A4_last_dim": (_set("blobs.lv_endo_indices.shape", [5120, 4]),
                    "A4: anatomy.surfaces[0].indices"),
    "A4_first_dim": (_set("blobs.wall_outer_positions.shape", [19, 2562, 3]),
                     "A4: anatomy.surfaces[1].positions"),
    "A6_surfaces": (_dup_id("surfaces"), "A6: anatomy.surfaces"),
    "A6_landmarks": (_dup_id("landmarks"), "A6: landmarks"),
    "A6_views": (_dup_id("views"), "A6: procedure_template.views"),
    "A6_steps": (_dup_id("steps"), "A6: procedure_template.steps"),
    "A6_measurements": (_dup_id("measurement_definitions"),
                        "A6: procedure_template.measurement_definitions"),
    "A7_index": (_set("anatomy.cycle.phase_labels.1.phase_index", 20), "A7:"),
    "A7_repeated": (_dup_phase_label, "A7: anatomy.cycle.phase_labels: phase_index 0"),
    "A8_rest": (_set("sim_region.rest_phase_index", 20), "A8: sim_region.rest_phase_index"),
    "A8_recommended": (_set("procedure_template.rehearsal.recommended_phase_index", 3),
                       "A8: procedure_template.rehearsal.recommended_phase_index !="),
    "A9": (_set("sim_region.replaces_surfaces", ["no_such_surface"]), "A9:"),
    "A10": (_set("procedure_template.default_view", "no_such_view"), "A10:"),
    "A11_missing_landmark": (_measure("distance_to_landmark", None), "A11:"),
    "A11_landmark_without_kind": (_measure("wall_thickness", "conduction_zone"), "A11:"),
    "A11_unknown_landmark": (_measure("distance_to_landmark", "no_such_landmark"),
                             "A11: measurement_definitions[0]: unknown landmark_id"),
    "A12": (_step_tool_not_enabled, "A12: steps[2]"),
}


@pytest.mark.parametrize("case", sorted(GROUP_A_CASES))
def test_each_group_a_constraint_is_enforced(case: str) -> None:
    edit, expected = GROUP_A_CASES[case]
    doc = copy.deepcopy(_example())
    edit(doc)
    # The mutation keeps the manifest valid against the schema: only group A can catch it.
    errors_schema = [e.message for e in schema_validator("case-manifest").iter_errors(doc)]
    assert errors_schema == [], errors_schema
    errors = group_a_errors(doc)
    assert any(e.startswith(expected) for e in errors), errors


def _arrays() -> tuple[dict[str, Any], dict[str, np.ndarray]]:
    """A minimal manifest (only the parts group B reads) and matching valid arrays: one
    positively oriented tetrahedron, one triangle, two fixed nodes."""
    manifest = {
        "anatomy": {"surfaces": [{"positions": "p", "indices": "i"}]},
        "sim_region": {"nodes": "n", "tetrahedra": "t", "fixed_nodes": "f"},
        "blobs": {
            "p": {"dtype": "f32", "shape": [1, 3, 3]},
            "i": {"dtype": "u32", "shape": [1, 3]},
            "n": {"dtype": "f32", "shape": [4, 3]},
            "t": {"dtype": "u32", "shape": [1, 4]},
            "f": {"dtype": "u32", "shape": [2]},
        },
    }
    arrays = {
        "p": np.array([[[0, 0, 0], [1, 0, 0], [0, 1, 0]]], dtype=np.float32),
        "i": np.array([[0, 1, 2]], dtype=np.uint32),
        "n": np.array([[0, 0, 0], [1, 0, 0], [0, 1, 0], [0, 0, 1]], dtype=np.float32),
        "t": np.array([[0, 1, 2, 3]], dtype=np.uint32),
        "f": np.array([0, 2], dtype=np.uint32),
    }
    return manifest, arrays


def test_group_b_accepts_the_valid_minimal_arrays() -> None:
    manifest, arrays = _arrays()
    assert group_b_errors(manifest, arrays) == []


@pytest.mark.parametrize(("name", "value", "expected"), [
    ("p", np.array([[[0, 0, 0], [1, 0, 0], [0, np.inf, 0]]], dtype=np.float32), "B1"),
    ("i", np.array([[0, 1, 3]], dtype=np.uint32), "B2: anatomy.surfaces[0]"),
    ("t", np.array([[0, 1, 2, 4]], dtype=np.uint32), "B2: sim_region.tetrahedra"),
    ("f", np.array([0, 4], dtype=np.uint32), "B2: sim_region.fixed_nodes"),
    ("f", np.array([2, 2], dtype=np.uint32), "B3"),  # equal neighbours: not strictly increasing
    ("f", np.array([2, 0], dtype=np.uint32), "B3"),
    ("t", np.array([[0, 1, 1, 3]], dtype=np.uint32), "B4: sim_region.tetrahedra: a tetra"),
    ("t", np.array([[0, 2, 1, 3]], dtype=np.uint32), "B4: sim_region.tetrahedra: 1 tetra"),
    ("i", np.array([[0, 2, 2]], dtype=np.uint32), "B5"),
])
def test_each_group_b_constraint_is_enforced(name: str, value: np.ndarray,
                                             expected: str) -> None:
    manifest, arrays = _arrays()
    arrays[name] = value
    errors = group_b_errors(manifest, arrays)
    assert any(e.startswith(expected) for e in errors), errors


def test_group_b_accepts_zero_fixed_nodes() -> None:
    manifest, arrays = _arrays()
    arrays["f"] = np.zeros(0, dtype=np.uint32)
    assert group_b_errors(manifest, arrays) == []
