//! Helpers shared by the integration tests.
//!
//! The checks in this module are written independently of the crate internals on purpose:
//! the reference surface, the connectivity and the mass bookkeeping are recomputed from the
//! public mesh data only, so that they can disagree with the implementation.

#![allow(dead_code)]

use std::collections::BTreeMap;

use glam::{DVec3, Vec3};
use starkpel_sim::{TetMesh, TissueModel, XpbdTissue, NO_TET};

/// Raw bit patterns of a position array, for bit-exact comparisons.
pub fn bits(points: &[Vec3]) -> Vec<[u32; 3]> {
    points
        .iter()
        .map(|p| p.to_array().map(f32::to_bits))
        .collect()
}

/// Lower-case hexadecimal encoding.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Indices of the mesh nodes whose rest position satisfies `pred`.
pub fn nodes_where(mesh: &TetMesh, pred: impl Fn(Vec3) -> bool) -> Vec<u32> {
    mesh.nodes()
        .iter()
        .enumerate()
        .filter(|(_, p)| pred(**p))
        .map(|(i, _)| i as u32)
        .collect()
}

/// Signed volume of a tetrahedron given by four points.
pub fn tet_volume(p: [DVec3; 4]) -> f64 {
    (p[1] - p[0]).cross(p[2] - p[0]).dot(p[3] - p[0]) / 6.0
}

/// Volume enclosed by a triangle soup, by the divergence theorem: positive when the triangles
/// are counter-clockwise seen from outside. Only meaningful for closed surfaces. The sum is
/// taken relative to the first vertex so that it does not lose precision far from the origin.
pub fn surface_signed_volume(positions: &[Vec3], triangles: &[[u32; 3]]) -> f64 {
    let Some(first) = triangles.first() else {
        return 0.0;
    };
    let reference = positions[first[0] as usize].as_dvec3();
    triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|n| positions[n as usize].as_dvec3() - reference);
            a.dot(b.cross(c)) / 6.0
        })
        .sum()
}

/// Edge statistics of a triangle soup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeReport {
    /// Number of distinct undirected edges.
    pub edges: usize,
    /// Smallest number of triangles around an edge.
    pub min_triangles: usize,
    /// Largest number of triangles around an edge.
    pub max_triangles: usize,
    /// Edges that are not traversed the same number of times in both directions. Zero for a
    /// closed, consistently oriented surface.
    pub unbalanced: usize,
}

/// Counts, for every undirected edge, how many triangles traverse it in each direction.
pub fn edge_report(triangles: &[[u32; 3]]) -> EdgeReport {
    let mut edges: BTreeMap<(u32, u32), (usize, usize)> = BTreeMap::new();
    for tri in triangles {
        for k in 0..3 {
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            assert_ne!(a, b, "degenerate triangle {tri:?}");
            let entry = edges.entry((a.min(b), a.max(b))).or_insert((0, 0));
            if a < b {
                entry.0 += 1;
            } else {
                entry.1 += 1;
            }
        }
    }
    EdgeReport {
        edges: edges.len(),
        min_triangles: edges.values().map(|(f, b)| f + b).min().unwrap_or(0),
        max_triangles: edges.values().map(|(f, b)| f + b).max().unwrap_or(0),
        unbalanced: edges.values().filter(|(f, b)| f != b).count(),
    }
}

/// Rotates a triangle so that its smallest index comes first (orientation is preserved).
pub fn canonical(tri: [u32; 3]) -> [u32; 3] {
    let k = (0..3).min_by_key(|&k| tri[k]).unwrap();
    [tri[k], tri[(k + 1) % 3], tri[(k + 2) % 3]]
}

/// Canonical, sorted copy of a triangle list.
pub fn canonical_sorted(triangles: &[[u32; 3]]) -> Vec<[u32; 3]> {
    let mut out: Vec<[u32; 3]> = triangles.iter().map(|t| canonical(*t)).collect();
    out.sort_unstable();
    out
}

/// Boundary of the live tetrahedra recomputed from scratch: the faces that belong to exactly
/// one live tetrahedron, oriented away from that tetrahedron's fourth node using the rest
/// geometry. Returned in canonical, sorted form.
pub fn reference_surface(
    rest: &[Vec3],
    tets: &[[u32; 4]],
    removed: impl Fn(usize) -> bool,
) -> Vec<[u32; 3]> {
    let mut faces: BTreeMap<[u32; 3], Vec<[u32; 3]>> = BTreeMap::new();
    for (t, tet) in tets.iter().enumerate() {
        if removed(t) {
            continue;
        }
        for skip in 0..4 {
            let mut tri = [0u32; 3];
            let mut n = 0;
            for (k, &node) in tet.iter().enumerate() {
                if k != skip {
                    tri[n] = node;
                    n += 1;
                }
            }
            let [a, b, c] = tri.map(|i| rest[i as usize].as_dvec3());
            let opposite = rest[tet[skip] as usize].as_dvec3();
            if (b - a).cross(c - a).dot(opposite - a) > 0.0 {
                tri.swap(1, 2);
            }
            let mut key = tri;
            key.sort_unstable();
            faces.entry(key).or_default().push(tri);
        }
    }
    let mut out: Vec<[u32; 3]> = faces
        .into_values()
        .filter(|v| v.len() == 1)
        .map(|v| canonical(v[0]))
        .collect();
    out.sort_unstable();
    out
}

/// Connected components of the live tetrahedra, where two tetrahedra are connected when they
/// share a face. Each component is a sorted list of tetrahedron indices; components are
/// ordered by their smallest index.
pub fn live_components(mesh: &TetMesh, tissue: &XpbdTissue) -> Vec<Vec<u32>> {
    let count = mesh.tets().len();
    let mut seen = vec![false; count];
    let mut components = Vec::new();
    for start in 0..count {
        if seen[start] || tissue.is_tet_removed(start) {
            continue;
        }
        let mut component = Vec::new();
        let mut stack = vec![start as u32];
        seen[start] = true;
        while let Some(t) = stack.pop() {
            component.push(t);
            for &other in &mesh.neighbors()[t as usize] {
                if other == NO_TET {
                    continue;
                }
                let o = other as usize;
                if !seen[o] && !tissue.is_tet_removed(o) {
                    seen[o] = true;
                    stack.push(other);
                }
            }
        }
        component.sort_unstable();
        components.push(component);
    }
    components
}

/// Checks every structural invariant of a tissue model against values recomputed from the
/// mesh. Panics with `context` in the message on the first violation.
pub fn assert_invariants(mesh: &TetMesh, tissue: &XpbdTissue, context: &str) {
    let node_count = mesh.nodes().len();
    let tet_count = mesh.tets().len();
    assert_eq!(tissue.node_count(), node_count, "{context}: node count");
    assert_eq!(tissue.tet_count(), tet_count, "{context}: tet count");

    // Finite state.
    assert!(
        tissue.positions().iter().all(|p| p.is_finite()),
        "{context}: non-finite position"
    );
    assert!(
        tissue.velocities().iter().all(|v| v.is_finite()),
        "{context}: non-finite velocity"
    );

    // Removal bookkeeping.
    let removed: Vec<bool> = (0..tet_count).map(|t| tissue.is_tet_removed(t)).collect();
    let removed_count = removed.iter().filter(|r| **r).count();
    assert_eq!(
        tissue.live_tet_count(),
        tet_count - removed_count,
        "{context}: live count"
    );
    assert_eq!(
        tissue.removed_tet_count(),
        removed_count,
        "{context}: removed count"
    );
    let removed_volume: f64 = (0..tet_count)
        .filter(|t| removed[*t])
        .map(|t| mesh.tet_volume(t).unwrap())
        .sum();
    let total = mesh.total_volume();
    assert!(
        (tissue.removed_volume() - removed_volume).abs() <= 1e-12 * total,
        "{context}: removed volume {} vs {removed_volume}",
        tissue.removed_volume()
    );

    // Masses: a quarter of density * rest volume of every live incident tetrahedron.
    let density = f64::from(tissue.material().density);
    let mut mass = vec![0.0_f64; node_count];
    let mut incident = vec![0u32; node_count];
    for (t, tet) in mesh.tets().iter().enumerate() {
        if removed[t] {
            continue;
        }
        let share = 0.25 * density * mesh.tet_volume(t).unwrap();
        for &n in tet {
            mass[n as usize] += share;
            incident[n as usize] += 1;
        }
    }
    let mut mass_sum = 0.0_f64;
    for i in 0..node_count {
        let m = f64::from(tissue.masses()[i]);
        let w = f64::from(tissue.inverse_masses()[i]);
        mass_sum += m;
        assert!(
            (m - mass[i]).abs() <= 1e-5 * mass[i] + f64::MIN_POSITIVE,
            "{context}: node {i} mass {m} vs {}",
            mass[i]
        );
        let active = incident[i] > 0;
        assert_eq!(
            tissue.is_node_active(i as u32),
            active,
            "{context}: node {i} activity"
        );
        if !active {
            assert_eq!(m, 0.0, "{context}: inactive node {i} has mass");
            assert_eq!(w, 0.0, "{context}: inactive node {i} is dynamic");
            assert_eq!(
                tissue.velocities()[i],
                Vec3::ZERO,
                "{context}: inactive node {i} moves"
            );
        } else if tissue.is_node_fixed(i as u32) {
            assert_eq!(w, 0.0, "{context}: fixed node {i} is dynamic");
            assert_eq!(
                tissue.velocities()[i],
                Vec3::ZERO,
                "{context}: fixed node {i} moves"
            );
        } else {
            assert!(
                (w * mass[i] - 1.0).abs() <= 1e-5,
                "{context}: node {i} inverse mass {w} vs mass {}",
                mass[i]
            );
        }
    }
    let live_mass = density * (total - removed_volume);
    assert!(
        (mass_sum - live_mass).abs() <= 1e-5 * density * total,
        "{context}: total mass {mass_sum} vs {live_mass}"
    );

    // Surface: equals the boundary recomputed from scratch, is closed and consistently
    // oriented, and encloses exactly the live tetrahedra in the current configuration.
    let surface = tissue.surface_triangles();
    let reference = reference_surface(mesh.nodes(), mesh.tets(), |t| removed[t]);
    assert_eq!(
        canonical_sorted(surface),
        reference,
        "{context}: surface differs from reference"
    );
    let report = edge_report(surface);
    assert_eq!(
        report.unbalanced, 0,
        "{context}: surface is open or inconsistently oriented"
    );
    let enclosed = surface_signed_volume(tissue.positions(), surface);
    let live = tissue.live_volume();
    let scale: f64 = mesh
        .tets()
        .iter()
        .enumerate()
        .filter(|(t, _)| !removed[*t])
        .map(|(_, tet)| tet_volume(tet.map(|n| tissue.positions()[n as usize].as_dvec3())).abs())
        .sum::<f64>()
        .max(total);
    assert!(
        (enclosed - live).abs() <= 1e-9 * scale,
        "{context}: surface encloses {enclosed} but live tetrahedra add up to {live}"
    );

    // Grabs only hold dynamic nodes.
    for id in tissue.grab_ids() {
        for (node, target) in tissue.grab_targets(id).unwrap() {
            assert!(target.is_finite(), "{context}: non-finite grab target");
            assert!(
                tissue.inverse_masses()[node as usize] > 0.0,
                "{context}: grab {id:?} holds the kinematic node {node}"
            );
        }
    }
}
