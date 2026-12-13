"""Synthetic phantom: determinism, mesh validity, cycle, volumes, landmarks, units."""

from __future__ import annotations

import json
import math
import pathlib
from collections import Counter

import numpy as np
import pytest

from starkpel_pipeline.phantom import (
    PhantomError,
    PhantomParams,
    activation,
    build_phantom,
    write_phantom_draft,
)
from support import (
    SMALL,
    load_draft,
    run_cli,
    schema_validator,
    surface_volume_closed_by_fan,
    tet_volumes,
    winding_number_closed_by_fan,
)


def _files(root: pathlib.Path) -> dict[str, bytes]:
    return {str(p.relative_to(root)): p.read_bytes() for p in sorted(root.rglob("*"))
            if p.is_file()}


def _faces(tets: np.ndarray) -> tuple[Counter[tuple[int, ...]], list[tuple[int, int, int]]]:
    """Count of every unoriented face and the oriented boundary faces (outward for positively
    oriented tetrahedra)."""
    local = [(1, 2, 3), (0, 3, 2), (0, 1, 3), (0, 2, 1)]  # outward for positive orientation
    count: Counter[tuple[int, ...]] = Counter()
    oriented: dict[tuple[int, ...], tuple[int, int, int]] = {}
    for tet in tets.astype(np.int64):
        for f in local:
            face = (int(tet[f[0]]), int(tet[f[1]]), int(tet[f[2]]))
            key = tuple(sorted(face))
            count[key] += 1
            oriented[key] = face
    boundary = [oriented[k] for k, n in count.items() if n == 1]
    return count, boundary


@pytest.fixture(scope="module")
def default(default_draft: pathlib.Path) -> tuple[dict, dict[str, np.ndarray]]:
    return load_draft(default_draft)


# --- determinism ------------------------------------------------------------------------------


def test_same_parameters_give_identical_bytes(default_draft: pathlib.Path,
                                              tmp_path: pathlib.Path) -> None:
    # Second generation in a separate process, through the command line.
    run_cli("phantom", "--out", str(tmp_path / "again"), check=True)
    first = _files(default_draft)
    second = _files(tmp_path / "again")
    assert first.keys() == second.keys()
    for name in first:
        assert first[name] == second[name], name


def test_other_parameters_give_other_geometry_and_case_id(tmp_path: pathlib.Path) -> None:
    a = build_phantom(PhantomParams(**SMALL))
    b = build_phantom(PhantomParams(**SMALL, ejection_fraction=0.4))
    assert a.case_id != b.case_id
    assert not np.array_equal(a.endo_positions, b.endo_positions)
    assert np.array_equal(a.nodes, b.nodes)  # same rest geometry


# --- tetrahedral mesh ------------------------------------------------------------------------


def test_tetrahedra_have_positive_volume(default: tuple[dict, dict]) -> None:
    _, blobs = default
    vol = tet_volumes(blobs["sim_nodes"], blobs["sim_tets"])
    assert vol.min() > 0.0
    assert vol.min() > 1e-4 * vol.mean()  # no near-degenerate element
    assert len(set(map(tuple, np.sort(blobs["sim_tets"], axis=1)))) == len(blobs["sim_tets"])


def test_mesh_is_conforming_including_the_seam(default: tuple[dict, dict]) -> None:
    doc, blobs = default
    tets = blobs["sim_tets"]
    count, boundary = _faces(tets)
    assert max(count.values()) == 2, "a face is shared by more than two tetrahedra"
    params = doc["generator_parameters"]["parameters"]
    nc, nl, nt = (params["mesh_circumferential"], params["mesh_longitudinal"],
                  params["mesh_transmural"])
    # Every hexahedron in 6 tetrahedra, every apical prism in 3.
    assert len(tets) == 6 * nc * (nl - 1) * nt + 3 * nc * nt
    # Boundary = inner and outer surfaces (apical fan + 2 triangles per quad) + base ring.
    # A non-conforming face anywhere (for instance at the circumferential seam) would add
    # boundary faces inside the wall and break this count.
    expected_boundary = 2 * (nc + 2 * nc * (nl - 1)) + 2 * nc * nt
    assert len(boundary) == expected_boundary


def test_mesh_boundary_is_closed_and_oriented(default: tuple[dict, dict]) -> None:
    _, blobs = default
    nodes = blobs["sim_nodes"].astype(np.float64)
    _, boundary = _faces(blobs["sim_tets"])
    directed = Counter()
    undirected = Counter()
    for a, b, c in boundary:
        for e in ((a, b), (b, c), (c, a)):
            directed[e] += 1
            undirected[tuple(sorted(e))] += 1
    assert set(undirected.values()) == {2}  # every edge in exactly two boundary triangles
    assert set(directed.values()) == {1}  # ... once in each direction: consistent orientation
    assert all((b, a) in directed for (a, b) in directed)
    vertices = {v for f in boundary for v in f}
    euler = len(vertices) - len(undirected) + len(boundary)
    assert euler == 2  # a closed surface of genus 0 (the wall is a thick cup)
    arr = np.asarray(boundary)
    q = nodes - nodes.mean(axis=0)
    enclosed = np.einsum("ij,ij->i", q[arr[:, 0]], np.cross(q[arr[:, 1]], q[arr[:, 2]])).sum()
    enclosed /= 6.0
    total = tet_volumes(blobs["sim_nodes"], blobs["sim_tets"]).sum()
    assert enclosed == pytest.approx(total, rel=1e-9)


def test_fixed_nodes_are_the_basal_ring(default: tuple[dict, dict]) -> None:
    doc, blobs = default
    fixed = blobs["sim_fixed"].astype(np.int64)
    nodes = blobs["sim_nodes"]
    params = doc["generator_parameters"]["parameters"]
    assert np.all(np.diff(fixed) > 0)
    assert len(fixed) == params["mesh_circumferential"] * (params["mesh_transmural"] + 1)
    top = nodes[:, 1].max()
    assert np.all(nodes[fixed, 1] > top - 0.002)
    free = np.setdiff1d(np.arange(len(nodes)), fixed)
    assert nodes[free, 1].max() < nodes[fixed, 1].min()


# --- surfaces and cycle ----------------------------------------------------------------------


def test_surface_topology_is_constant_and_valid_in_every_phase(
    default: tuple[dict, dict],
) -> None:
    doc, blobs = default
    phases = doc["manifest"]["anatomy"]["cycle"]["phase_count"]
    for surface in doc["manifest"]["anatomy"]["surfaces"]:
        pos = blobs[surface["positions"]].astype(np.float64)
        tri = blobs[surface["indices"]].astype(np.int64)
        assert pos.shape[0] == phases
        assert pos.shape[2] == 3
        assert tri.max() < pos.shape[1]
        p0 = pos[0]
        rest = np.cross(p0[tri[:, 1]] - p0[tri[:, 0]], p0[tri[:, 2]] - p0[tri[:, 0]])
        for k in range(phases):
            p = pos[k]
            n = np.cross(p[tri[:, 1]] - p[tri[:, 0]], p[tri[:, 2]] - p[tri[:, 0]])
            area = 0.5 * np.linalg.norm(n, axis=1)
            assert area.min() > 1e-9, f"{surface['id']} phase {k}: degenerate triangle"
            assert np.all(np.einsum("ij,ij->i", n, rest) > 0), f"phase {k}: flipped triangle"


def test_surfaces_face_away_from_the_cavity(default: tuple[dict, dict]) -> None:
    doc, blobs = default
    for surface in doc["manifest"]["anatomy"]["surfaces"]:
        p = blobs[surface["positions"]][0].astype(np.float64)
        tri = blobs[surface["indices"]].astype(np.int64)
        n = np.cross(p[tri[:, 1]] - p[tri[:, 0]], p[tri[:, 2]] - p[tri[:, 0]])
        centroid = p[tri].mean(axis=1)
        axis_point = np.array([0.0, 1.0, 0.0]) * centroid[:, [1]]  # point on the long axis
        outward = centroid - axis_point
        # Near the apex the outward direction is along -Y.
        apex = centroid[:, 1] < p[:, 1].min() + 0.004
        outward[apex] = [0.0, -1.0, 0.0]
        assert np.mean(np.einsum("ij,ij->i", n, outward) > 0) > 0.99, surface["id"]
        # Positive enclosed volume when closed at the base: counter-clockwise seen from outside.
        assert surface_volume_closed_by_fan(p, tri) > 0


def test_cycle_is_periodic(default: tuple[dict, dict]) -> None:
    doc, blobs = default
    es = doc["generator_parameters"]["parameters"]["end_systole_fraction"]
    assert activation(1.0, es) == pytest.approx(activation(0.0, es), abs=1e-15)
    assert activation(0.0, es) == 0.0
    assert activation(es, es) == pytest.approx(1.0)
    for surface in doc["manifest"]["anatomy"]["surfaces"]:
        pos = blobs[surface["positions"]].astype(np.float64)
        steps = [np.abs(pos[k + 1] - pos[k]).max() for k in range(len(pos) - 1)]
        closing = np.abs(pos[0] - pos[-1]).max()
        assert closing > 0.0
        assert closing <= max(steps), "the last phase does not lead back to the first"


@pytest.mark.parametrize("fraction", [0.30, 0.55, 0.70])
def test_cavity_volume_follows_the_configured_fraction(fraction: float) -> None:
    params = PhantomParams(**SMALL, ejection_fraction=fraction)
    ph = build_phantom(params)
    tri = ph.surface_triangles
    vols = np.array([surface_volume_closed_by_fan(ph.endo_positions[k], tri)
                     for k in range(params.phase_count)])
    act = activation(np.arange(params.phase_count) / params.phase_count,
                     params.end_systole_fraction)
    expected = vols[0] * (1.0 - fraction * act)
    # Tolerance: bisection to 1e-15 plus float32 rounding of the vertices (~1e-7 relative)
    # and a different fan centre in this independent implementation.
    np.testing.assert_allclose(vols, expected, rtol=1e-4)
    measured_ef = 1.0 - vols.min() / vols[0]
    peak = act.max()
    assert measured_ef == pytest.approx(fraction * peak, abs=1e-4)


def test_default_cavity_volume_and_ejection(default: tuple[dict, dict]) -> None:
    _, blobs = default
    tri = blobs["lv_endo_indices"]
    pos = blobs["lv_endo_positions"]
    vols = [surface_volume_closed_by_fan(pos[k], tri) for k in range(len(pos))]
    # End-systole falls on phase 7 of 20 (0.35 x 20), where the activation is 1.
    assert 1.0 - min(vols) / vols[0] == pytest.approx(0.55, abs=1e-4)
    assert 50e-6 < vols[0] < 200e-6  # plausible order of magnitude in m^3 (50 to 200 ml)


def test_wall_volume_is_conserved_within_tolerance(default: tuple[dict, dict]) -> None:
    """The model conserves the first-order wall volume (integral of thickness times mid-wall
    area) exactly; what remains is the curvature term of the parallel-surface volume formula
    (integral of K h^3 / 12) and discretisation. Measured in this container with the default
    parameters and this closure: at most +0.53 % (end-systole). The same test computes the
    counterfactual (same mid-wall motion, constant thickness): about -25 % at end-systole.
    A 2 % tolerance therefore separates the model from that failure by a wide margin."""
    _, blobs = default
    tri = blobs["lv_endo_indices"].astype(np.int64)
    outer = blobs["wall_outer_positions"].astype(np.float64)
    inner = blobs["lv_endo_positions"].astype(np.float64)
    rest_thickness = np.linalg.norm(outer[0] - inner[0], axis=1)[:, None]

    def wall(out: np.ndarray, inn: np.ndarray) -> float:
        return surface_volume_closed_by_fan(out, tri) - surface_volume_closed_by_fan(inn, tri)

    volumes, constant_thickness = [], []
    for k in range(len(outer)):
        volumes.append(wall(outer[k], inner[k]))
        mid = (outer[k] + inner[k]) / 2
        n = outer[k] - inner[k]
        n /= np.linalg.norm(n, axis=1)[:, None]
        constant_thickness.append(wall(mid + rest_thickness / 2 * n, mid - rest_thickness / 2 * n))
    variation = np.abs(np.asarray(volumes) / volumes[0] - 1.0).max()
    counterfactual = np.abs(np.asarray(constant_thickness) / constant_thickness[0] - 1.0).max()
    assert variation < 0.02
    assert counterfactual > 0.10  # the check would catch a model without wall thickening


def test_septal_sector_is_thicker_than_the_opposite_sector(
    default: tuple[dict, dict],
) -> None:
    doc, blobs = default
    params = doc["generator_parameters"]["parameters"]
    outer = blobs["wall_outer_positions"][0].astype(np.float64)
    inner = blobs["lv_endo_positions"][0].astype(np.float64)
    base_y = outer[:, 1].max()
    septal = math.radians(params["septal_azimuth_deg"])

    def mean_radius(points: np.ndarray, azimuth: float) -> float:
        az = np.arctan2(points[:, 2], points[:, 0])
        d_az = np.abs(np.angle(np.exp(1j * (az - azimuth))))
        band = (points[:, 1] < base_y - 0.008) & (points[:, 1] > base_y - 0.022)
        sel = band & (d_az < math.radians(10))
        assert sel.sum() >= 3
        return float(np.hypot(points[sel, 0], points[sel, 2]).mean())

    septal_thickness = mean_radius(outer, septal) - mean_radius(inner, septal)
    opposite_thickness = mean_radius(outer, septal + math.pi) - mean_radius(inner, septal + math.pi)
    assert opposite_thickness == pytest.approx(params["wall_thickness_m"], rel=0.1)
    assert septal_thickness > opposite_thickness + 0.5 * params["septal_extra_thickness_m"]


# --- landmarks, units, manifest parts ---------------------------------------------------------


def test_landmarks_are_inside_the_model_box(default: tuple[dict, dict]) -> None:
    doc, blobs = default
    outer = blobs["wall_outer_positions"][0].astype(np.float64)
    lo, hi = outer.min(axis=0), outer.max(axis=0)
    landmarks = doc["manifest"]["landmarks"]
    assert {lm["id"] for lm in landmarks} == {
        "aortic_annulus_ref", "conduction_zone", "mitral_apparatus"}
    for lm in landmarks:
        assert lm["origin"] == "synthetic"
        assert lm["demo_value"] is True
        g = lm["geometry"]
        if g["type"] == "polyline":
            pts = np.asarray(g["points"])
        elif g["type"] == "sphere":
            c = np.asarray(g["center"])
            pts = np.vstack([c - g["radius_m"], c + g["radius_m"]])
        else:
            pts = np.asarray([g["position"]])
        assert np.all(pts >= lo - 1e-9), lm["id"]
        assert np.all(pts <= hi + 1e-9), lm["id"]
    kinds = {lm["id"]: (lm["geometry"]["type"], lm["kind"]) for lm in landmarks}
    assert kinds["aortic_annulus_ref"][0] == "polyline"
    assert kinds["conduction_zone"][0] == "polyline"
    assert kinds["mitral_apparatus"] == ("sphere", "hard_limit")


def test_units_are_metres_with_plausible_dimensions(default: tuple[dict, dict]) -> None:
    doc, blobs = default
    assert doc["manifest"]["units"] == "m"
    outer = blobs["wall_outer_positions"][0].astype(np.float64)
    extent = outer.max(axis=0) - outer.min(axis=0)
    # Default parameters: outer diameter about 68 mm, height about 82 mm.
    assert np.all(extent > 0.04)
    assert np.all(extent < 0.12)
    assert np.abs(outer).max() < 0.1
    # Centred on the origin (so the default view places it 15 cm above the table).
    centre = (outer.max(axis=0) + outer.min(axis=0)) / 2
    assert np.abs(centre).max() < 0.002


def test_manifest_parts_follow_the_contract(default: tuple[dict, dict]) -> None:
    doc, _ = default
    m = doc["manifest"]
    assert m["synthetic"] is True
    assert m["source"]["kind"] == "synthetic_phantom"
    assert m["deid_attestation"] is None
    assert m["sim_region"]["rest_phase_index"] == 0
    assert m["procedure_template"]["rehearsal"]["recommended_phase_index"] == 0
    assert m["sim_region"]["material"]["validated"] is False
    labels = {pl["label"]: pl["phase_index"] for pl in m["anatomy"]["cycle"]["phase_labels"]}
    assert labels == {"end_diastole": 0, "end_systole": 7}
    errors = list(schema_validator("procedure-template").iter_errors(m["procedure_template"]))
    assert errors == []
    note = doc["generator_parameters"]["note"]
    assert "illustrative" in note


# --- parameter errors -------------------------------------------------------------------------


def test_out_of_range_parameter_is_named_and_nothing_is_written(tmp_path: pathlib.Path) -> None:
    with pytest.raises(PhantomError, match="ejection_fraction"):
        build_phantom(PhantomParams(ejection_fraction=1.5))
    proc = run_cli("phantom", "--out", str(tmp_path / "x"), "--mesh-transmural", "0")
    assert proc.returncode == 1
    assert "mesh_transmural" in proc.stderr
    assert not (tmp_path / "x").exists()


def test_incoherent_geometry_is_refused(tmp_path: pathlib.Path) -> None:
    params = PhantomParams(**SMALL, septal_extra_thickness_m=0.03, ejection_fraction=0.85,
                           wall_thickness_m=0.02)
    with pytest.raises(PhantomError):
        build_phantom(params)
    with pytest.raises(PhantomError, match="cavity_long_semiaxis_m"):
        PhantomParams(cavity_radius_m=0.04, cavity_long_semiaxis_m=0.03).validate()


def test_existing_non_empty_output_is_not_overwritten(tmp_path: pathlib.Path) -> None:
    out = tmp_path / "out"
    out.mkdir()
    (out / "keep.txt").write_text("x")
    with pytest.raises(Exception, match="not empty"):
        write_phantom_draft(build_phantom(PhantomParams(**SMALL)), out)
    assert [p.name for p in out.iterdir()] == ["keep.txt"]


def test_generator_parameters_are_recorded(default_draft: pathlib.Path) -> None:
    doc = json.loads((default_draft / "bundle-draft.json").read_text(encoding="utf-8"))
    params = doc["generator_parameters"]["parameters"]
    assert params["case_id"] == doc["manifest"]["case_id"]
    assert params["phase_count"] == 20


# --- landmarks and validity with other geometries ---------------------------------------------

#: Geometries far from the defaults (all within the admitted ranges). The landmark placement
#: was once written in absolute millimetres for the default cavity only.
GEOMETRIES = {
    "small": dict(cavity_radius_m=0.0127, cavity_long_semiaxis_m=0.03, base_height_m=0.006,
                  wall_thickness_m=0.004, septal_extra_thickness_m=0.003,
                  septal_center_below_base_m=0.006, septal_half_length_m=0.006),
    "narrow_long": dict(cavity_radius_m=0.0102, cavity_long_semiaxis_m=0.078,
                        base_height_m=0.02, wall_thickness_m=0.0035,
                        septal_extra_thickness_m=0.0035, ejection_fraction=0.4),
    "short": dict(cavity_radius_m=0.01, cavity_long_semiaxis_m=0.02, base_height_m=0.0,
                  wall_thickness_m=0.003, septal_extra_thickness_m=0.002,
                  septal_center_below_base_m=0.005, septal_half_length_m=0.004,
                  ejection_fraction=0.3),
    "large": dict(cavity_radius_m=0.05, cavity_long_semiaxis_m=0.11, base_height_m=0.02,
                  wall_thickness_m=0.02, septal_extra_thickness_m=0.02,
                  septal_center_below_base_m=0.03, septal_half_length_m=0.04),
}


@pytest.mark.parametrize("name", sorted(GEOMETRIES))
def test_landmarks_follow_the_geometry(name: str) -> None:
    ph = build_phantom(PhantomParams(**SMALL, **GEOMETRIES[name]))
    outer = ph.outer_positions[0].astype(np.float64)
    lo, hi = outer.min(axis=0), outer.max(axis=0)
    for lm in ph.landmarks:
        g = lm["geometry"]
        if g["type"] == "polyline":
            pts = np.asarray(g["points"])
        else:
            c = np.asarray(g["center"])
            pts = np.vstack([c - g["radius_m"], c + g["radius_m"]])
        assert np.all(pts >= lo - 1e-9), (name, lm["id"])
        assert np.all(pts <= hi + 1e-9), (name, lm["id"])
    sphere = next(lm["geometry"] for lm in ph.landmarks if lm["geometry"]["type"] == "sphere")
    # The centre of the mitral region is inside the cavity at the rest phase.
    w = winding_number_closed_by_fan(np.asarray(sphere["center"]), ph.endo_positions[0],
                                     ph.surface_triangles)
    assert abs(abs(w) - 1.0) < 0.05, (name, w)
    # The radius scales with the cavity (8 mm for the default 24 mm radius).
    assert 0.0 < sphere["radius_m"] <= GEOMETRIES[name]["cavity_radius_m"] / 3 + 1e-9
    # The conduction polyline lies in the wall: inside the outer surface, outside the cavity.
    cz = next(lm["geometry"]["points"] for lm in ph.landmarks if lm["id"] == "conduction_zone")
    for q in cz:
        assert abs(winding_number_closed_by_fan(np.asarray(q), ph.endo_positions[0],
                                                ph.surface_triangles)) < 0.05, name
        assert abs(winding_number_closed_by_fan(np.asarray(q), ph.outer_positions[0],
                                                ph.surface_triangles)) > 0.95, name


def test_default_landmarks_are_inside_the_cavity_and_wall(default: tuple[dict, dict]) -> None:
    doc, blobs = default
    endo = blobs["lv_endo_positions"][0]
    tri = blobs["lv_endo_indices"]
    landmarks = {lm["id"]: lm["geometry"] for lm in doc["manifest"]["landmarks"]}
    w = winding_number_closed_by_fan(np.asarray(landmarks["mitral_apparatus"]["center"]),
                                     endo, tri)
    assert abs(abs(w) - 1.0) < 0.05
    assert landmarks["mitral_apparatus"]["radius_m"] == 0.008


def test_small_valid_geometry_is_not_refused_at_default_resolution() -> None:
    """The check that the endocardium stays off the long axis is relative to the size of each
    ring: an absolute threshold refused this small but valid cavity at default resolution
    (its rings next to the apex are below half a millimetre by construction)."""
    params = PhantomParams(cavity_radius_m=0.01, cavity_long_semiaxis_m=0.02, base_height_m=0.0,
                           wall_thickness_m=0.003, septal_extra_thickness_m=0.002,
                           septal_center_below_base_m=0.005, septal_half_length_m=0.004,
                           ejection_fraction=0.3, phase_count=4)
    ph = build_phantom(params)
    nodes = ph.nodes.astype(np.float64)
    assert np.all(tet_volumes(nodes, ph.tetrahedra) > 0)


def test_title_that_is_not_valid_unicode_is_refused(tmp_path: pathlib.Path) -> None:
    with pytest.raises(PhantomError, match="title"):
        PhantomParams(title="x\ud800").validate()
