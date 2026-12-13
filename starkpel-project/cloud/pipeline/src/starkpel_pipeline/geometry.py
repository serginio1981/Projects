"""Small geometric helpers on triangle and tetrahedron meshes (numpy, float64 arithmetic)."""

from __future__ import annotations

import numpy as np
import numpy.typing as npt

__all__ = [
    "boundary_edges",
    "closed_volume",
    "tet_signed_volume6",
    "triangle_normals",
    "wall_volume",
]

FloatArray = npt.NDArray[np.float64]
IntArray = npt.NDArray[np.int64]


def tet_signed_volume6(nodes: npt.ArrayLike, tets: npt.ArrayLike) -> FloatArray:
    """Six times the signed volume of each tetrahedron:
    ``dot(cross(b - a, c - a), d - a)`` computed in float64 (positive = positively oriented)."""
    p = np.asarray(nodes, dtype=np.float64)
    t = np.asarray(tets, dtype=np.int64)
    a, b, c, d = (p[t[:, k]] for k in range(4))
    result: FloatArray = np.einsum("ij,ij->i", np.cross(b - a, c - a), d - a)
    return result


def triangle_normals(positions: npt.ArrayLike, triangles: npt.ArrayLike) -> FloatArray:
    """Non-normalised normals ``(b - a) x (c - a)`` (length = twice the area)."""
    p = np.asarray(positions, dtype=np.float64)
    t = np.asarray(triangles, dtype=np.int64)
    a, b, c = (p[t[:, k]] for k in range(3))
    return np.cross(b - a, c - a)


def boundary_edges(triangles: npt.ArrayLike) -> IntArray:
    """Directed edges ``(a, b)`` of the triangles whose reverse ``(b, a)`` does not occur.

    For a consistently oriented open surface these are its boundary edges, oriented as in the
    triangles. Returned sorted lexicographically (deterministic).
    """
    t = np.asarray(triangles, dtype=np.int64)
    edges = np.concatenate([t[:, [0, 1]], t[:, [1, 2]], t[:, [2, 0]]])
    present = {(int(a), int(b)) for a, b in edges}
    out = sorted((a, b) for a, b in present if (b, a) not in present)
    return np.asarray(out, dtype=np.int64).reshape(-1, 2)


def _signed_volume_sum(p: FloatArray, tri: IntArray) -> float:
    a, b, c = (p[tri[:, k]] for k in range(3))
    return float(np.einsum("ij,ij->i", a, np.cross(b, c)).sum() / 6.0)


def closed_volume(
    positions: npt.ArrayLike, triangles: npt.ArrayLike, edges: IntArray | None = None
) -> float:
    """Volume enclosed by a consistently oriented surface whose holes are closed with fans.

    Every boundary loop is closed by triangles from the centroid of all boundary vertices to
    each boundary edge (reversed), which is exact for a single planar loop and a close
    approximation for a single nearly planar loop. Positive when the triangles face outwards.
    Computed about the centroid of the vertices to limit cancellation. ``edges`` may pass the
    result of :func:`boundary_edges` when the same topology is evaluated many times.
    """
    p = np.asarray(positions, dtype=np.float64)
    t = np.asarray(triangles, dtype=np.int64)
    origin = p.mean(axis=0)
    q = p - origin
    volume = _signed_volume_sum(q, t)
    if edges is None:
        edges = boundary_edges(t)
    if len(edges):
        centre = q[np.unique(edges)].mean(axis=0)
        a = q[edges[:, 1]]
        b = q[edges[:, 0]]
        volume += float(np.einsum("ij,ij->i", np.broadcast_to(centre, a.shape),
                                  np.cross(a, b)).sum() / 6.0)
    return volume


def wall_volume(
    outer: npt.ArrayLike, inner: npt.ArrayLike, triangles: npt.ArrayLike
) -> float:
    """Volume between two surfaces with the same topology, both facing away from the cavity,
    closed along their common boundary by a strip of triangles between corresponding
    vertices."""
    po = np.asarray(outer, dtype=np.float64)
    pi = np.asarray(inner, dtype=np.float64)
    t = np.asarray(triangles, dtype=np.int64)
    n = len(po)
    p = np.concatenate([po, pi])
    origin = p.mean(axis=0)
    p = p - origin
    tris = [t, t[:, ::-1] + n]
    edges = boundary_edges(t)
    if len(edges):
        a, b = edges[:, 0], edges[:, 1]
        tris.append(np.stack([b, a, a + n], axis=1))
        tris.append(np.stack([b, a + n, b + n], axis=1))
    return _signed_volume_sum(p, np.concatenate(tris))
