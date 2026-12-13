"""Test helpers written independently of the package internals where it matters (schema
registry, volumes, blob reading), so that the tests check the outputs, not the code that
produced them."""

from __future__ import annotations

import json
import math
import os
import pathlib
import shutil
import subprocess
import sys
from typing import Any

import numpy as np
from jsonschema import Draft202012Validator
from referencing import Registry, Resource

PIPELINE_DIR = pathlib.Path(__file__).resolve().parents[1]
CONTRACTS_DIR = PIPELINE_DIR.parents[1] / "contracts"


def schema_validator(name: str) -> Draft202012Validator:
    docs = [json.loads(p.read_text(encoding="utf-8"))
            for p in (CONTRACTS_DIR / "jsonschema").glob("*.schema.json")]
    registry = Registry().with_resources(
        [(d["$id"], Resource.from_contents(d)) for d in docs]
    )
    schema = next(d for d in docs if d["$id"] == f"urn:starkpel:contracts:v1:{name}")
    return Draft202012Validator(schema, registry=registry)


def read_blobs(root: pathlib.Path, specs: dict[str, Any]) -> dict[str, np.ndarray]:
    """Read blobs given name -> {dtype, shape} (draft) or full manifest entries."""
    out = {}
    for name, spec in specs.items():
        dtype = {"f32": "<f4", "u32": "<u4"}[spec["dtype"]]
        data = (root / "blobs" / f"{name}.bin").read_bytes()
        assert len(data) == 4 * math.prod(spec["shape"])
        out[name] = np.frombuffer(data, dtype=dtype).reshape(spec["shape"])
    return out


def load_draft(draft: pathlib.Path) -> tuple[dict[str, Any], dict[str, np.ndarray]]:
    doc = json.loads((draft / "bundle-draft.json").read_text(encoding="utf-8"))
    return doc, read_blobs(draft, doc["blobs"])


def tet_volumes(nodes: np.ndarray, tets: np.ndarray) -> np.ndarray:
    p = nodes.astype(np.float64)
    t = tets.astype(np.int64)
    a, b, c, d = p[t[:, 0]], p[t[:, 1]], p[t[:, 2]], p[t[:, 3]]
    return np.einsum("ij,ij->i", np.cross(b - a, c - a), d - a) / 6.0


def surface_volume_closed_by_fan(positions: np.ndarray, triangles: np.ndarray) -> float:
    """Volume of an oriented open surface closed by a fan from the mean of its boundary
    vertices (independent implementation for the tests)."""
    p = positions.astype(np.float64)
    t = triangles.astype(np.int64)
    directed = {}
    for tri in t:
        for k in range(3):
            directed[(int(tri[k]), int(tri[(k + 1) % 3]))] = True
    boundary = [(a, b) for (a, b) in directed if (b, a) not in directed]
    tris = [tuple(x) for x in t]
    c_index = len(p)
    centre = p[sorted({v for e in boundary for v in e})].mean(axis=0)
    p = np.vstack([p, centre])
    tris += [(c_index, b, a) for a, b in boundary]
    arr = np.asarray(tris)
    q = p - p.mean(axis=0)
    a, b, c = q[arr[:, 0]], q[arr[:, 1]], q[arr[:, 2]]
    return float(np.einsum("ij,ij->i", a, np.cross(b, c)).sum() / 6.0)


def winding_number_closed_by_fan(point: np.ndarray, positions: np.ndarray,
                                 triangles: np.ndarray) -> float:
    """Generalised winding number of ``point`` with respect to an open oriented surface closed
    by a fan from the mean of its boundary vertices (solid angles, Van Oosterom and Strackee):
    about +1 or -1 inside, about 0 outside. Independent implementation for the tests."""
    p = positions.astype(np.float64)
    t = triangles.astype(np.int64)
    directed = {(int(tri[k]), int(tri[(k + 1) % 3])) for tri in t for k in range(3)}
    boundary = [(a, b) for (a, b) in directed if (b, a) not in directed]
    centre = p[sorted({v for e in boundary for v in e})].mean(axis=0)
    p = np.vstack([p, centre])
    t = np.vstack([t, np.array([(len(p) - 1, b, a) for a, b in boundary])])
    a, b, c = (p[t[:, k]] - np.asarray(point, dtype=np.float64) for k in range(3))
    la, lb, lc = (np.linalg.norm(x, axis=1) for x in (a, b, c))
    numerator = np.einsum("ij,ij->i", a, np.cross(b, c))
    denominator = (la * lb * lc + np.einsum("ij,ij->i", a, b) * lc
                   + np.einsum("ij,ij->i", a, c) * lb + np.einsum("ij,ij->i", b, c) * la)
    return float(2.0 * np.arctan2(numerator, denominator).sum() / (4.0 * math.pi))


def run_cli(*args: str, check: bool = False, env: dict[str, str] | None = None,
            timeout: float = 300) -> subprocess.CompletedProcess[str]:
    full_env = dict(os.environ)
    if env:
        full_env.update(env)
    proc = subprocess.run(
        [sys.executable, "-m", "starkpel_pipeline", *args],
        capture_output=True, text=True, env=full_env, timeout=timeout,
    )
    if check and proc.returncode != 0:
        raise AssertionError(f"exit {proc.returncode}\nstdout:\n{proc.stdout}\n"
                             f"stderr:\n{proc.stderr}")
    return proc


def copy_tree(src: pathlib.Path, dst: pathlib.Path) -> pathlib.Path:
    shutil.copytree(src, dst)
    return dst


#: Small but complete phantom parameters for tests that do not need the default resolution.
SMALL = {
    "surface_circumferential": 24,
    "surface_longitudinal": 12,
    "mesh_circumferential": 12,
    "mesh_longitudinal": 5,
    "mesh_transmural": 2,
    "phase_count": 8,
}
