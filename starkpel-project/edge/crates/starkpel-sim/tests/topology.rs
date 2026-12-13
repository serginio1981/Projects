//! Element removal, surface extraction and geometric queries.
//!
//! Required tests covered here: (6) resection volume converges to the analytic sphere volume,
//! (7) an incision through the block leaves two disconnected components, (8) the surface is
//! closed and oriented outwards, (9) tissue thickness along a ray.

mod common;

use common::{
    assert_invariants, bits, canonical_sorted, edge_report, live_components, nodes_where,
    reference_surface, surface_signed_volume,
};
use glam::{DVec3, Vec3};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use starkpel_sim::{
    total_thickness, BladeSweep, Material, Region, RemovalReport, SimConfig, TetMesh, TissueModel,
    XpbdTissue,
};

fn tissue_for(mesh: &TetMesh) -> XpbdTissue {
    XpbdTissue::new(mesh, Material::default(), SimConfig::default()).unwrap()
}

fn cube(n: u32, size: f32) -> TetMesh {
    TetMesh::block([n, n, n], Vec3::splat(size), Vec3::ZERO).unwrap()
}

/// Removes exactly the six tetrahedra of cell `(i, j, k)` of a cubic-cell block: a ball of
/// half a cell around the cell centre contains the six centroids of the cell (at 0.354 cells
/// from the centre) and none of the neighbours (the closest is at 0.79 cells).
fn remove_cell(tissue: &mut XpbdTissue, cell: f32, i: u32, j: u32, k: u32) -> RemovalReport {
    let centre = Vec3::new(i as f32 + 0.5, j as f32 + 0.5, k as f32 + 0.5) * cell;
    tissue.resect(&Region::sphere(centre, 0.5 * cell))
}

// ----- required test 6 ---------------------------------------------------------------------

/// Required test 6: resecting a sphere inside a block removes a volume that converges to
/// `4/3 pi r^3` when the mesh is refined.
///
/// The centroid rule is a quadrature of the indicator function of the ball: its error is the
/// sum of the signed errors of the boundary tetrahedra, so it shrinks with the element size
/// but not monotonically for one particular sphere position. To make "the error decreases" a
/// statement about the method and not about one lucky position, the test averages the
/// absolute error over five sphere positions (fixed, chosen off the grid) at each of three
/// resolutions, and also checks every single position at the finest resolution.
#[test]
fn resected_sphere_volume_converges_to_the_analytic_value() {
    let size = 0.08_f32;
    let radius = 0.025_f32;
    let exact = 4.0 / 3.0 * std::f64::consts::PI * f64::from(radius).powi(3);
    let centres = [
        Vec3::new(0.0413, 0.0387, 0.0402),
        Vec3::new(0.0391, 0.0420, 0.0376),
        Vec3::new(0.0440, 0.0405, 0.0431),
        Vec3::new(0.0367, 0.0372, 0.0419),
        Vec3::new(0.0402, 0.0434, 0.0398),
    ];

    let mut mean_errors = Vec::new();
    let mut finest_worst = 0.0_f64;
    for n in [8u32, 16, 32] {
        let mesh = cube(n, size);
        let mut tissue = tissue_for(&mesh);
        let intact = tissue.snapshot();
        let tet_volume = f64::from(size).powi(3) / f64::from(n).powi(3) / 6.0;
        let mut sum = 0.0_f64;
        for centre in centres {
            tissue.restore(&intact).unwrap();
            assert_eq!(tissue.removed_volume(), 0.0);
            let report = tissue.resect(&Region::sphere(centre, radius));
            assert!(report.tets_removed > 0);
            // The report, the accumulated counter and the element count agree.
            assert_eq!(tissue.removed_volume(), report.rest_volume_removed);
            assert_eq!(tissue.removed_tet_count(), report.tets_removed as usize);
            let by_count = f64::from(report.tets_removed) * tet_volume;
            assert!((report.rest_volume_removed - by_count).abs() < 1e-6 * by_count);
            let error = ((report.rest_volume_removed - exact) / exact).abs();
            sum += error;
            if n == 32 {
                finest_worst = finest_worst.max(error);
            }
        }
        mean_errors.push(sum / centres.len() as f64);
    }
    println!(
        "sphere resection, mean |relative volume error| at 8/16/32 cells per side: {:.3e} / {:.3e} / {:.3e}; worst at 32: {:.3e}",
        mean_errors[0], mean_errors[1], mean_errors[2], finest_worst
    );
    assert!(
        mean_errors[1] < mean_errors[0] / 2.0,
        "no convergence 8 -> 16: {mean_errors:?}"
    );
    assert!(
        mean_errors[2] < mean_errors[1] / 2.0,
        "no convergence 16 -> 32: {mean_errors:?}"
    );
    assert!(
        mean_errors[2] < 2.0e-3,
        "mean error at the finest mesh: {mean_errors:?}"
    );
    assert!(
        finest_worst < 5.0e-3,
        "worst error at the finest mesh: {finest_worst}"
    );
}

/// The centroid test uses the CURRENT configuration: after moving the whole block rigidly, a
/// sphere at the old location removes nothing and a sphere at the new location removes the
/// same elements that it would have removed before the move.
#[test]
fn resection_uses_the_deformed_configuration() {
    let mesh = cube(4, 0.04);
    let centre = Vec3::new(0.018, 0.021, 0.019);
    let radius = 0.012;

    let mut reference = tissue_for(&mesh);
    let expected = reference.resect(&Region::sphere(centre, radius));
    assert!(expected.tets_removed > 10);

    let mut moved = tissue_for(&mesh);
    let all: Vec<u32> = (0..mesh.nodes().len() as u32).collect();
    moved.fix_nodes(&all).unwrap();
    // A translation by a power of two keeps the coordinates exactly representable.
    let shift = Vec3::new(0.5, 0.0, 0.0);
    for &node in &all {
        let p = moved.rest_positions()[node as usize] + shift;
        moved.set_fixed_position(node, p).unwrap();
    }
    assert_eq!(
        moved.resect(&Region::sphere(centre, radius)).tets_removed,
        0
    );
    let report = moved.resect(&Region::sphere(centre + shift, radius));
    assert_eq!(report.tets_removed, expected.tets_removed);
    for t in 0..mesh.tets().len() {
        assert_eq!(
            moved.is_tet_removed(t),
            reference.is_tet_removed(t),
            "tet {t}"
        );
    }
    assert_invariants(&mesh, &moved, "after resection in the moved configuration");
}

#[test]
fn capsule_union_and_invalid_regions() {
    let mesh = cube(4, 0.04);
    let cell = 0.01_f32;

    // A capsule along z through the centre of one cell column removes exactly that column:
    // the centroids of the column lie within 0.354 cells of the axis and those of the
    // neighbouring columns at 0.75 cells or more.
    let mut tissue = tissue_for(&mesh);
    let axis = Vec3::new(1.5 * cell, 2.5 * cell, 0.0);
    let column = Region::capsule(axis - Vec3::Z * 0.01, axis + Vec3::Z * 0.05, 0.5 * cell);
    let report = tissue.resect(&column);
    assert_eq!(report.tets_removed, 4 * 6);
    assert!((report.rest_volume_removed - 4.0e-6).abs() < 1e-11);
    // The column is open at both ends: a ray along its axis finds no tissue at all
    // (zero residual thickness: a perforation).
    assert!(tissue
        .ray_thickness(axis + Vec3::Z * 0.1, -Vec3::Z)
        .is_empty());

    // A union removes what its parts would remove together, and parts may overlap.
    let a = Region::sphere(Vec3::new(0.5, 0.5, 0.5) * cell, 0.5 * cell);
    let b = Region::sphere(Vec3::new(3.5, 3.5, 3.5) * cell, 0.5 * cell);
    let mut tissue = tissue_for(&mesh);
    let report = tissue.resect(&Region::union(vec![a.clone(), b.clone(), a.clone()]));
    assert_eq!(report.tets_removed, 12);
    // Resecting the same region again finds nothing left.
    assert_eq!(
        tissue.resect(&Region::union(vec![a, b])),
        RemovalReport::NONE
    );

    // Invalid or empty regions remove nothing and do not touch the surface version.
    let version = tissue.surface_version();
    for region in [
        Region::sphere(Vec3::new(f32::NAN, 0.0, 0.0), 1.0),
        Region::sphere(Vec3::splat(0.02), -1.0),
        Region::sphere(Vec3::splat(0.02), f32::INFINITY),
        Region::capsule(Vec3::ZERO, Vec3::splat(f32::INFINITY), 0.1),
        Region::union(vec![]),
        Region::sphere(Vec3::splat(5.0), 0.01),
    ] {
        assert_eq!(tissue.resect(&region), RemovalReport::NONE, "{region:?}");
    }
    assert_eq!(tissue.surface_version(), version);
}

// ----- required test 7 ---------------------------------------------------------------------

/// Blade sweep covering the whole cross-section of the block at `x = plane_x`.
fn full_cut(plane_x: f32) -> BladeSweep {
    BladeSweep::new(
        Vec3::new(plane_x, -0.01, -0.01),
        Vec3::new(plane_x, -0.01, 0.05),
        Vec3::new(plane_x, 0.05, -0.01),
        Vec3::new(plane_x, 0.05, 0.05),
    )
}

/// Required test 7: an incision with a plane through the block leaves two disconnected
/// components, checked on the face connectivity of the live tetrahedra.
#[test]
fn incision_through_the_block_leaves_two_components() {
    // 6 x 4 x 4 cells of 1 cm. The blade plane x = 3.25 cm lies inside cell layer i = 3.
    let cells = [6u32, 4, 4];
    let mesh = TetMesh::block(cells, Vec3::new(0.06, 0.04, 0.04), Vec3::ZERO).unwrap();
    let mut tissue = tissue_for(&mesh);
    assert_eq!(live_components(&mesh, &tissue).len(), 1);
    let version = tissue.surface_version();

    let report = tissue.incise(&full_cut(0.0325));
    // Every tetrahedron of the layer contains both ends of its cell diagonal, which lie on
    // opposite x faces of the cell, so each has an edge across the plane: the whole layer
    // (4 x 4 cells x 6) goes, and nothing else does.
    assert_eq!(report.tets_removed, 4 * 4 * 6);
    assert!((report.rest_volume_removed - 0.01 * 0.04 * 0.04).abs() < 1e-10);
    assert_eq!(tissue.removed_volume(), report.rest_volume_removed);
    assert_eq!(tissue.surface_version(), version + 1);
    for (t, tet) in mesh.tets().iter().enumerate() {
        let xs = tet.map(|n| mesh.nodes()[n as usize].x);
        let crosses = xs.iter().any(|x| *x < 0.0325) && xs.iter().any(|x| *x > 0.0325);
        assert_eq!(tissue.is_tet_removed(t), crosses, "tet {t}");
    }

    let components = live_components(&mesh, &tissue);
    assert_eq!(components.len(), 2, "expected two components");
    assert_eq!(components[0].len(), 3 * 4 * 4 * 6);
    assert_eq!(components[1].len(), 2 * 4 * 4 * 6);
    // Each component lies entirely on one side of the blade.
    for (component, left) in components.iter().zip([true, false]) {
        for &t in component {
            for &n in &mesh.tets()[t as usize] {
                let x = mesh.nodes()[n as usize].x;
                assert!(
                    if left { x < 0.0325 } else { x > 0.0325 },
                    "tet {t} on the wrong side"
                );
            }
        }
    }
    // No constraint may still join the two sides: both new faces are part of the surface and
    // the surface is the boundary of two separate boxes.
    assert_invariants(&mesh, &tissue, "after the full cut");
    let report = edge_report(tissue.surface_triangles());
    assert_eq!((report.min_triangles, report.max_triangles), (2, 2));
    assert_eq!(
        tissue.surface_triangles().len(),
        2 * 2 * (3 * 4 + 4 * 4 + 3 * 4) + 2 * 2 * (2 * 4 + 4 * 4 + 2 * 4)
    );
    // All nodes still belong to some live tetrahedron.
    assert!((0..mesh.nodes().len() as u32).all(|n| tissue.is_node_active(n)));
}

/// After the cut the two parts are mechanically independent: with the left end clamped and
/// gravity on, the right part falls freely while the left part stays.
#[test]
fn severed_part_falls_freely() {
    let cells = [6u32, 4, 4];
    let mesh = TetMesh::block(cells, Vec3::new(0.06, 0.04, 0.04), Vec3::ZERO).unwrap();
    let material = Material {
        damping: 0.0,
        ..Material::default()
    };
    let config = SimConfig {
        gravity: Vec3::new(0.0, -9.81, 0.0),
        ..SimConfig::default()
    };
    let mut tissue = XpbdTissue::new(&mesh, material, config).unwrap();
    let clamp = nodes_where(&mesh, |p| p.x < 1e-6);
    tissue.fix_nodes(&clamp).unwrap();
    tissue.incise(&full_cut(0.0325));

    let steps = 30u32;
    for _ in 0..steps {
        tissue.step().unwrap();
    }
    // Semi-implicit Euler free fall after N substeps of length h: g h^2 N (N + 1) / 2.
    let substeps = f64::from(steps * config.substeps);
    let h = f64::from(config.dt) / f64::from(config.substeps);
    let expected_drop = 9.81 * h * h * substeps * (substeps + 1.0) / 2.0;
    assert!((expected_drop - 0.3078).abs() < 1e-3, "{expected_drop}");
    for (i, rest) in mesh.nodes().iter().enumerate() {
        let d = tissue.positions()[i] - *rest;
        if rest.x > 0.0325 {
            // Uniform gravity does not deform a free body: every node drops by the same amount.
            assert!(
                (f64::from(-d.y) - expected_drop).abs() < 1e-3 * expected_drop,
                "node {i} dropped {} instead of {expected_drop}",
                -d.y
            );
            assert!(d.x.abs() < 1e-5 && d.z.abs() < 1e-5);
        } else {
            // The clamped stub only sags under its own weight.
            assert!(d.length() < 5e-3, "clamped part moved by {}", d.length());
        }
    }
}

#[test]
fn partial_and_degenerate_incisions() {
    let cells = [6u32, 4, 4];
    let mesh = TetMesh::block(cells, Vec3::new(0.06, 0.04, 0.04), Vec3::ZERO).unwrap();

    // A blade that only reaches the upper half of the cross-section does not separate.
    let mut tissue = tissue_for(&mesh);
    let half = BladeSweep::new(
        Vec3::new(0.0325, 0.0225, -0.01),
        Vec3::new(0.0325, 0.0225, 0.05),
        Vec3::new(0.0325, 0.05, -0.01),
        Vec3::new(0.0325, 0.05, 0.05),
    );
    let report = tissue.incise(&half);
    assert!(report.tets_removed > 0 && report.tets_removed < 4 * 4 * 6);
    assert_eq!(live_components(&mesh, &tissue).len(), 1);
    // Only elements of the blade's cell layer and upper half are affected.
    for (t, tet) in mesh.tets().iter().enumerate() {
        if tissue.is_tet_removed(t) {
            let p = tet.map(|n| mesh.nodes()[n as usize]);
            assert!(
                p.iter().all(|q| q.x > 0.03 - 1e-6 && q.x < 0.04 + 1e-6),
                "tet {t}"
            );
            assert!(p.iter().any(|q| q.y > 0.0225), "tet {t} is below the blade");
        }
    }
    assert_invariants(&mesh, &tissue, "after the partial cut");

    // Sweeps that cover no area, miss the tissue or are not finite remove nothing.
    let mut tissue = tissue_for(&mesh);
    let still = BladeSweep::new(
        Vec3::new(0.0325, -0.01, 0.02),
        Vec3::new(0.0325, 0.05, 0.02),
        Vec3::new(0.0325, -0.01, 0.02),
        Vec3::new(0.0325, 0.05, 0.02),
    );
    let outside = BladeSweep::new(
        Vec3::new(0.2, -0.01, -0.01),
        Vec3::new(0.2, -0.01, 0.05),
        Vec3::new(0.2, 0.05, -0.01),
        Vec3::new(0.2, 0.05, 0.05),
    );
    let broken = BladeSweep {
        a1: Vec3::new(f32::NAN, 0.0, 0.0),
        ..full_cut(0.0325)
    };
    for sweep in [still, outside, broken] {
        assert_eq!(tissue.incise(&sweep), RemovalReport::NONE, "{sweep:?}");
    }
    assert_eq!(tissue.surface_version(), 0);

    // A blade exactly on a grid plane touches the edges of both neighbouring layers at their
    // end points; both layers go and the block is still separated in two.
    let report = tissue.incise(&full_cut(0.03));
    assert_eq!(report.tets_removed, 2 * 4 * 4 * 6);
    assert_eq!(live_components(&mesh, &tissue).len(), 2);
    // The nodes of the grid plane itself have lost all their tetrahedra.
    for (i, p) in mesh.nodes().iter().enumerate() {
        assert_eq!(
            tissue.is_node_active(i as u32),
            (p.x - 0.03).abs() > 1e-6,
            "node {i}"
        );
    }
    assert_invariants(&mesh, &tissue, "after the cut on a grid plane");
}

// ----- required test 8 ---------------------------------------------------------------------

/// Required test 8: the surface is closed (every edge shared by exactly two triangles in the
/// manifold cases) and oriented outwards (its signed volume equals the sum of the volumes of
/// the live tetrahedra).
#[test]
fn surface_is_closed_and_oriented_outwards() {
    let cells = [4u32, 4, 4];
    let cell = 0.01_f32;
    let mesh = cube(4, 0.04);
    let mut tissue = tissue_for(&mesh);

    // Intact block: 2 triangles per boundary cell face, a closed 2-manifold.
    let surface = tissue.surface_triangles().to_vec();
    assert_eq!(surface.len(), 2 * 6 * 16);
    let report = edge_report(&surface);
    assert_eq!(
        (
            report.min_triangles,
            report.max_triangles,
            report.unbalanced
        ),
        (2, 2, 0)
    );
    // Euler characteristic of a sphere: V - E + F = 2.
    let mut vertices: Vec<u32> = surface.iter().flatten().copied().collect();
    vertices.sort_unstable();
    vertices.dedup();
    assert_eq!(
        vertices.len() as i64 - report.edges as i64 + surface.len() as i64,
        2
    );
    let enclosed = surface_signed_volume(tissue.positions(), &surface);
    assert!(
        (enclosed - 6.4e-5).abs() < 1e-10,
        "enclosed volume {enclosed}"
    );
    assert!((enclosed - tissue.live_volume()).abs() < 1e-14);
    assert_eq!(tissue.surface_version(), 0);
    // Outward orientation, triangle by triangle: the normal points away from the centre.
    let centre = Vec3::splat(0.02);
    for tri in &surface {
        let [a, b, c] = tri.map(|n| tissue.positions()[n as usize]);
        let normal = (b - a).cross(c - a);
        assert!(
            normal.dot((a + b + c) / 3.0 - centre) > 0.0,
            "triangle {tri:?} points inwards"
        );
    }

    // An interior cubic cavity (one whole cell): still a 2-manifold, now with two shells; the
    // cavity shell is oriented towards the cavity, so the signed volume drops by one cell.
    let removed = remove_cell(&mut tissue, cell, 1, 2, 1);
    assert_eq!(removed.tets_removed, 6);
    assert_eq!(tissue.surface_version(), 1);
    let surface = tissue.surface_triangles().to_vec();
    assert_eq!(surface.len(), 2 * 6 * 16 + 2 * 6);
    let report = edge_report(&surface);
    assert_eq!(
        (
            report.min_triangles,
            report.max_triangles,
            report.unbalanced
        ),
        (2, 2, 0)
    );
    let enclosed = surface_signed_volume(tissue.positions(), &surface);
    assert!(
        (enclosed - (6.4e-5 - 1.0e-6)).abs() < 1e-10,
        "enclosed volume {enclosed}"
    );
    assert!((enclosed - tissue.live_volume()).abs() < 1e-14);
    assert_invariants(&mesh, &tissue, "block with a cubic cavity");

    // A spherical resection that breaks through a face. The staircase boundary may have edges
    // shared by more than two triangles, but it stays closed and consistently oriented.
    let mut tissue = tissue_for(&mesh);
    tissue.resect(&Region::sphere(Vec3::new(0.04, 0.021, 0.019), 0.013));
    let surface = tissue.surface_triangles().to_vec();
    let report = edge_report(&surface);
    assert_eq!(report.unbalanced, 0);
    assert_eq!(report.min_triangles % 2, 0);
    assert!(report.min_triangles >= 2);
    let enclosed = surface_signed_volume(tissue.positions(), &surface);
    assert!((enclosed - tissue.live_volume()).abs() < 1e-14);
    assert!((enclosed - (6.4e-5 - tissue.removed_volume())).abs() < 1e-10);
    assert_eq!(
        canonical_sorted(&surface),
        reference_surface(mesh.nodes(), mesh.tets(), |t| tissue.is_tet_removed(t))
    );

    // In a deformed configuration the surface still encloses exactly the live tetrahedra.
    let bottom = nodes_where(&mesh, |p| p.y < 1e-6);
    tissue.fix_nodes(&bottom).unwrap();
    let grab = tissue
        .grab_begin(Vec3::new(0.01, 0.04, 0.02), 0.012)
        .unwrap();
    tissue
        .grab_move(grab, Vec3::new(0.005, 0.05, 0.025))
        .unwrap();
    for _ in 0..60 {
        tissue.step().unwrap();
    }
    let moved = tissue
        .positions()
        .iter()
        .zip(tissue.rest_positions())
        .map(|(a, b)| (*a - *b).length())
        .fold(0.0_f32, f32::max);
    assert!(moved > 2e-3, "the block was not deformed ({moved} m)");
    let enclosed = surface_signed_volume(tissue.positions(), tissue.surface_triangles());
    assert!((enclosed - tissue.live_volume()).abs() < 1e-12);
    assert_invariants(&mesh, &tissue, "deformed block with a resection");
    let _ = cells;
}

/// The triangle order is a function of the removed set only, and the version counts changes.
#[test]
fn surface_order_is_deterministic_and_version_counts_topology_changes() {
    let mesh = cube(4, 0.04);
    let region_a = Region::sphere(Vec3::new(0.012, 0.03, 0.02), 0.011);
    let region_b = Region::capsule(
        Vec3::new(0.03, 0.0, 0.03),
        Vec3::new(0.03, 0.04, 0.03),
        0.006,
    );

    let mut one = tissue_for(&mesh);
    let mut two = tissue_for(&mesh);
    assert_eq!(one.surface_version(), 0);
    one.resect(&region_a);
    assert_eq!(one.surface_version(), 1);
    one.resect(&region_b);
    assert_eq!(one.surface_version(), 2);
    // Removing nothing is not a topology change.
    assert_eq!(one.resect(&region_a).tets_removed, 0);
    assert_eq!(one.surface_version(), 2);

    // Same removed set reached in the other order: identical triangle list, in the same order.
    two.resect(&region_b);
    two.resect(&region_a);
    assert_eq!(one.surface_triangles(), two.surface_triangles());

    // Steps and grabs do not change the topology.
    one.step().unwrap();
    let grab = one.grab_begin(Vec3::splat(0.0), 0.02).unwrap();
    one.step().unwrap();
    one.grab_end(grab);
    assert_eq!(one.surface_version(), 2);

    // Restoring a snapshot with a different removed set is a topology change (and the version
    // never goes back); restoring the same removed set is not.
    let intact = tissue_for(&mesh).snapshot();
    let cut = one.snapshot();
    one.restore(&cut).unwrap();
    assert_eq!(one.surface_version(), 2);
    one.restore(&intact).unwrap();
    assert_eq!(one.surface_version(), 3);
    assert_eq!(one.surface_triangles().len(), 2 * 6 * 16);
    one.restore(&cut).unwrap();
    assert_eq!(one.surface_version(), 4);
    assert_eq!(one.surface_triangles(), two.surface_triangles());
}

/// Nodes left without live tetrahedra become inactive: no mass, no motion, not grabbable,
/// invisible to the nearest-node query; their last position stays in the state.
#[test]
fn orphan_nodes_become_inactive() {
    let cells = [4u32, 4, 4];
    let mesh = cube(4, 0.04);
    let config = SimConfig {
        gravity: Vec3::new(0.0, -9.81, 0.0),
        ..SimConfig::default()
    };
    let mut tissue = XpbdTissue::new(&mesh, Material::default(), config).unwrap();
    tissue
        .fix_nodes(&nodes_where(&mesh, |p| p.y < 1e-6))
        .unwrap();

    let orphan = TetMesh::block_node(cells, 2, 2, 2);
    let at = mesh.nodes()[orphan as usize];
    // Node (2, 2, 2) is an end of the body diagonal of its eight cells, so it belongs to all
    // of their 48 tetrahedra. Their centroids are 0.935 cells away from the node and every
    // other centroid is at 1.25 cells or more: a ball of 1.05 cells removes exactly those 48.
    let report = tissue.resect(&Region::sphere(at, 0.0105));
    assert_eq!(report.tets_removed, 48);
    for (t, tet) in mesh.tets().iter().enumerate() {
        assert_eq!(tissue.is_tet_removed(t), tet.contains(&orphan), "tet {t}");
    }
    assert!(!tissue.is_node_active(orphan));
    assert_eq!(tissue.masses()[orphan as usize], 0.0);
    assert_eq!(tissue.inverse_masses()[orphan as usize], 0.0);
    let inactive: Vec<u32> = (0..mesh.nodes().len() as u32)
        .filter(|&n| !tissue.is_node_active(n))
        .collect();
    assert_eq!(inactive, vec![orphan], "only the centre node is orphaned");

    // It cannot be grabbed, alone or with others.
    assert!(tissue.grab_begin(at, 0.004).is_none());
    let grab = tissue.grab_begin(at, 0.011).unwrap();
    assert!(tissue
        .grab_targets(grab)
        .unwrap()
        .iter()
        .all(|(n, _)| *n != orphan));
    tissue.grab_end(grab);

    // It is skipped by the nearest-node query even when the query point is on top of it.
    let nearest = tissue.nearest_node(at).unwrap();
    assert_ne!(nearest.node, orphan);
    assert!((nearest.distance - 0.01).abs() < 1e-6);

    // It does not move, while the rest of the block sags under gravity.
    let before = bits(&[tissue.positions()[orphan as usize]]);
    for _ in 0..60 {
        tissue.step().unwrap();
    }
    assert_eq!(bits(&[tissue.positions()[orphan as usize]]), before);
    let top = TetMesh::block_node(cells, 2, 4, 2) as usize;
    assert!(tissue.positions()[top].y < mesh.nodes()[top].y - 1e-5);
    assert_invariants(&mesh, &tissue, "block with an orphan node");
}

// ----- required test 9 ---------------------------------------------------------------------

fn assert_interval(interval: &starkpel_sim::RayInterval, enter: f32, exit: f32) {
    assert!(
        (interval.t_enter - enter).abs() < 2e-6 && (interval.t_exit - exit).abs() < 2e-6,
        "interval [{}, {}] instead of [{enter}, {exit}]",
        interval.t_enter,
        interval.t_exit
    );
}

/// Required test 9: thickness of live tissue along a ray, in a block of known thickness and
/// after resecting a known layer.
#[test]
fn ray_thickness_in_a_block_and_after_removing_a_layer() {
    let cell = 0.01_f32;
    let mesh = cube(4, 0.04);
    let mut tissue = tissue_for(&mesh);
    let origin = Vec3::new(0.013, 0.026, 0.1);

    // Intact block, 4 cm thick; the ray starts 6 cm above the top face. The direction does
    // not need to be normalised: distances are in metres either way.
    for direction in [Vec3::new(0.0, 0.0, -1.0), Vec3::new(0.0, 0.0, -7.5)] {
        let hits = tissue.ray_thickness(origin, direction);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_interval(&hits[0], 0.06, 0.10);
        assert!((total_thickness(&hits) - 0.04).abs() < 2e-6);
    }

    // Oblique ray against the analytic slab intersection with the box [0, 0.04]^3.
    let o = Vec3::new(-0.05, 0.021, 0.013);
    let d = Vec3::new(1.0, 0.11, 0.23).normalize();
    let (mut t_in, mut t_out) = (0.0_f32, f32::INFINITY);
    for axis in 0..3 {
        let (a, b) = ((0.0 - o[axis]) / d[axis], (0.04 - o[axis]) / d[axis]);
        t_in = t_in.max(a.min(b));
        t_out = t_out.min(a.max(b));
    }
    assert!(
        t_out - t_in > 0.03,
        "the reference ray must cross the block"
    );
    let hits = tissue.ray_thickness(o, d);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_interval(&hits[0], t_in, t_out);

    // Origin inside the tissue, a ray that misses, a ray pointing away, unusable arguments.
    let inside = tissue.ray_thickness(Vec3::new(0.013, 0.026, 0.015), Vec3::Z);
    assert_eq!(inside.len(), 1);
    assert_interval(&inside[0], 0.0, 0.025);
    assert!(tissue
        .ray_thickness(Vec3::new(0.2, 0.2, 0.1), -Vec3::Z)
        .is_empty());
    assert!(tissue.ray_thickness(origin, Vec3::Z).is_empty());
    assert!(tissue.ray_thickness(origin, Vec3::ZERO).is_empty());
    assert!(tissue
        .ray_thickness(origin, Vec3::new(0.0, f32::NAN, -1.0))
        .is_empty());
    assert!(tissue
        .ray_thickness(Vec3::splat(f32::INFINITY), -Vec3::Z)
        .is_empty());

    // Remove the top cell layer (z > 3 cm). A ball of radius 10 m resting on the plane
    // z = 3 cm is flat to within 0.04 mm over the block, and the centroids closest to that
    // plane are a quarter of a cell (2.5 mm) away on either side, so the ball contains
    // exactly the centroids of the top layer.
    let big = 10.0_f32;
    let layer = Region::sphere(Vec3::new(0.02, 0.02, 0.03 + big), big);
    let report = tissue.resect(&layer);
    assert_eq!(report.tets_removed, 16 * 6);
    assert!((report.rest_volume_removed - 0.04 * 0.04 * 0.01).abs() < 1e-10);
    let hits = tissue.ray_thickness(origin, -Vec3::Z);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_interval(&hits[0], 0.07, 0.10);
    assert!((total_thickness(&hits) - 0.03).abs() < 2e-6);

    // Remove one interior cell under the ray: two stretches of tissue with a 1 cm gap.
    let report = remove_cell(&mut tissue, cell, 1, 2, 1);
    assert_eq!(report.tets_removed, 6);
    let hits = tissue.ray_thickness(origin, -Vec3::Z);
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert_interval(&hits[0], 0.07, 0.08);
    assert_interval(&hits[1], 0.09, 0.10);
    assert!((total_thickness(&hits) - 0.02).abs() < 4e-6);
    // A ray through another column does not see the cavity.
    let hits = tissue.ray_thickness(Vec3::new(0.033, 0.026, 0.1), -Vec3::Z);
    assert_eq!(hits.len(), 1);
    assert_interval(&hits[0], 0.07, 0.10);
    // The accumulated removed volume is the layer plus the cell.
    assert!((tissue.removed_volume() - (1.6e-5 + 1.0e-6)).abs() < 1e-10);
}

/// The thickness is measured in the current configuration: stretching the block to 1.5 times
/// its height (all nodes kinematic) stretches the interval by the same factor.
#[test]
fn ray_thickness_follows_the_deformation() {
    let mesh = cube(4, 0.04);
    let mut tissue = tissue_for(&mesh);
    let all: Vec<u32> = (0..mesh.nodes().len() as u32).collect();
    tissue.fix_nodes(&all).unwrap();
    for &node in &all {
        let rest = tissue.rest_positions()[node as usize];
        tissue
            .set_fixed_position(node, Vec3::new(rest.x, rest.y, 1.5 * rest.z))
            .unwrap();
    }
    tissue.step().unwrap();
    let hits = tissue.ray_thickness(Vec3::new(0.013, 0.026, 0.1), -Vec3::Z);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_interval(&hits[0], 0.04, 0.10);
}

// ----- other queries -----------------------------------------------------------------------

#[test]
fn nearest_node_and_distance_to_surface() {
    let cells = [4u32, 4, 4];
    let mesh = cube(4, 0.04);
    let mut tissue = tissue_for(&mesh);

    // Nearest node: exact hit, a point near a node, ties resolved to the lowest index.
    let node = TetMesh::block_node(cells, 3, 1, 2);
    let at = mesh.nodes()[node as usize];
    let hit = tissue.nearest_node(at).unwrap();
    assert_eq!((hit.node, hit.distance), (node, 0.0));
    let hit = tissue
        .nearest_node(at + Vec3::new(0.002, -0.001, 0.002))
        .unwrap();
    assert_eq!(hit.node, node);
    assert!((hit.distance - 0.003).abs() < 1e-7);
    let tie = tissue.nearest_node(Vec3::new(0.005, 0.0, 0.0)).unwrap();
    assert_eq!(tie.node, TetMesh::block_node(cells, 0, 0, 0));
    assert!(tissue.nearest_node(Vec3::new(f32::NAN, 0.0, 0.0)).is_none());

    // Distance to the surface: outside a face, outside a corner, on the surface, inside.
    let above = tissue
        .distance_to_surface(Vec3::new(0.013, 0.07, 0.022))
        .unwrap();
    assert!((above.distance - 0.03).abs() < 1e-7);
    assert!((above.point - Vec3::new(0.013, 0.04, 0.022)).length() < 1e-7);
    let tri = tissue.surface_triangles()[above.triangle as usize];
    assert!(tri
        .iter()
        .all(|n| (mesh.nodes()[*n as usize].y - 0.04).abs() < 1e-7));
    let corner = tissue
        .distance_to_surface(Vec3::new(-0.01, -0.02, -0.02))
        .unwrap();
    assert!((corner.distance - 0.03).abs() < 1e-7);
    assert!(corner.point.length() < 1e-7);
    let on = tissue
        .distance_to_surface(Vec3::new(0.04, 0.011, 0.017))
        .unwrap();
    assert!(on.distance < 1e-7);
    // The distance is unsigned: a point 8 mm under the top face, inside the tissue.
    let inside = tissue
        .distance_to_surface(Vec3::new(0.019, 0.032, 0.021))
        .unwrap();
    assert!((inside.distance - 0.008).abs() < 1e-7);
    assert!(tissue
        .distance_to_surface(Vec3::new(0.0, f32::INFINITY, 0.0))
        .is_none());

    // After carving a cavity around the block centre the nearest surface is the cavity wall.
    let centre = Vec3::splat(0.02);
    let before = tissue.distance_to_surface(centre).unwrap();
    assert!((before.distance - 0.02).abs() < 1e-7);
    for (i, j, k) in [
        (1, 1, 1),
        (2, 1, 1),
        (1, 2, 1),
        (2, 2, 1),
        (1, 1, 2),
        (2, 1, 2),
        (1, 2, 2),
        (2, 2, 2),
    ] {
        assert_eq!(remove_cell(&mut tissue, 0.01, i, j, k).tets_removed, 6);
    }
    let after = tissue.distance_to_surface(centre).unwrap();
    assert!(
        (after.distance - 0.01).abs() < 1e-7,
        "distance {}",
        after.distance
    );
    // The centre node is now orphaned, so the nearest live node is on the cavity wall.
    let hit = tissue.nearest_node(centre).unwrap();
    assert!((hit.distance - 0.01).abs() < 1e-7);

    // Removing everything leaves no surface and no active node.
    let report = tissue.resect(&Region::sphere(centre, 1.0));
    assert_eq!(report.tets_removed as usize, mesh.tets().len() - 8 * 6);
    assert_eq!(tissue.live_tet_count(), 0);
    assert!(tissue.surface_triangles().is_empty());
    assert!(tissue.distance_to_surface(centre).is_none());
    assert!(tissue.nearest_node(centre).is_none());
    assert!(tissue
        .ray_thickness(Vec3::new(0.013, 0.026, 0.1), -Vec3::Z)
        .is_empty());
    assert!((tissue.removed_volume() - mesh.total_volume()).abs() < 1e-12);
    tissue.step().unwrap();
    assert_invariants(&mesh, &tissue, "fully resected block");
}

// ----- queries and cuts in the deformed configuration ----------------------------------------

/// Incisions and the point queries work on the CURRENT configuration. The block is moved
/// rigidly by half a metre (all nodes kinematic): a cut, a nearest-node query and a distance
/// query at the old location see nothing, and at the new location they give what the
/// unmoved block gives at the old one.
#[test]
fn incision_and_point_queries_use_the_deformed_configuration() {
    let cells = [4u32, 4, 4];
    let mesh = cube(4, 0.04);
    let shift = Vec3::new(0.5, 0.0, 0.0);

    let mut reference = tissue_for(&mesh);
    let mut moved = tissue_for(&mesh);
    let all: Vec<u32> = (0..mesh.nodes().len() as u32).collect();
    moved.fix_nodes(&all).unwrap();
    for &node in &all {
        let p = moved.rest_positions()[node as usize] + shift;
        moved.set_fixed_position(node, p).unwrap();
    }

    // Nearest node.
    let node = TetMesh::block_node(cells, 3, 1, 2);
    let at = mesh.nodes()[node as usize];
    let hit = moved
        .nearest_node(moved.positions()[node as usize])
        .unwrap();
    assert_eq!((hit.node, hit.distance), (node, 0.0));
    let far = moved.nearest_node(at).unwrap();
    assert!(
        (far.distance - 0.47).abs() < 1e-6,
        "the block is 0.47 m away from the old position of node {node}, got {far:?}"
    );
    assert_eq!(far.node, TetMesh::block_node(cells, 0, 1, 2));

    // Distance to the surface: 3 cm above the top face of the moved block.
    let query = Vec3::new(0.013, 0.07, 0.022);
    let near = moved.distance_to_surface(query + shift).unwrap();
    assert!((near.distance - 0.03).abs() < 1e-6, "{near:?}");
    assert!((near.point - (Vec3::new(0.013, 0.04, 0.022) + shift)).length() < 1e-6);
    let old = moved.distance_to_surface(query).unwrap();
    assert!(
        old.distance > 0.45,
        "nothing is left near the old location, got {old:?}"
    );
    let unmoved = reference.distance_to_surface(query).unwrap();
    assert_eq!(near.triangle, unmoved.triangle);

    // Incision: a full cut at the old location misses, the shifted one severs the block.
    let expected = reference.incise(&full_cut(0.0175));
    assert!(expected.tets_removed > 0);
    assert_eq!(moved.incise(&full_cut(0.0175)), RemovalReport::NONE);
    assert_eq!(moved.surface_version(), 0);
    let report = moved.incise(&full_cut(0.5175));
    assert_eq!(report.tets_removed, expected.tets_removed);
    for t in 0..mesh.tets().len() {
        assert_eq!(
            moved.is_tet_removed(t),
            reference.is_tet_removed(t),
            "tet {t}"
        );
    }
    assert_eq!(live_components(&mesh, &moved).len(), 2);
    assert_invariants(
        &mesh,
        &moved,
        "after an incision in the moved configuration",
    );
}

/// The thickness along a ray is the length of the UNION of the tetrahedra it crosses. In a
/// folded configuration two tetrahedra can overlap; an interval that lies inside another one
/// must not shorten the result.
///
/// Geometry: two tetrahedra share the base triangle `(0,0,0) (6,0,0) (0,6,0)` cm, with apexes
/// at `(2,2,5)` and `(2,2,-5)` cm. Folding the lower apex up to `(2,2,2.5)` puts the second
/// tetrahedron inside the first. A ray along +x at `y = 2 cm, z = 1 cm` crosses the horizontal
/// sections of both: the outer one is the base scaled by 0.8 about `(2,2)`, from `x = 0.4` to
/// `x + y = 5.6`, that is `x = 3.6` cm; the inner one is the base scaled by 0.6, from
/// `x = 0.8` to `x = 3.2` cm.
#[test]
fn ray_thickness_is_the_union_over_overlapping_tetrahedra() {
    let nodes = vec![
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(0.06, 0.0, 0.0),
        Vec3::new(0.0, 0.06, 0.0),
        Vec3::new(0.02, 0.02, 0.05),
        Vec3::new(0.02, 0.02, -0.05),
    ];
    let mesh = TetMesh::new(nodes, vec![[0, 1, 2, 3], [0, 2, 1, 4]]).unwrap();
    let mut tissue = tissue_for(&mesh);
    tissue.fix_nodes(&[0, 1, 2, 3, 4]).unwrap();

    // Unfolded: a vertical ray through both apexes crosses the two tetrahedra one after the
    // other, and they merge at the shared face.
    let hits = tissue.ray_thickness(Vec3::new(0.02, 0.02, 0.1), -Vec3::Z);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_interval(&hits[0], 0.05, 0.15);
    // The horizontal ray only crosses the upper one.
    let origin = Vec3::new(-0.1, 0.02, 0.01);
    let hits = tissue.ray_thickness(origin, Vec3::X);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_interval(&hits[0], 0.104, 0.136);

    // Folded: the second tetrahedron (now inverted) lies inside the first.
    tissue
        .set_fixed_position(4, Vec3::new(0.02, 0.02, 0.025))
        .unwrap();
    let hits = tissue.ray_thickness(origin, Vec3::X);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_interval(&hits[0], 0.104, 0.136);
    assert!((total_thickness(&hits) - 0.032).abs() < 4e-6);
    // Alone, the inner tetrahedron spans 0.8 to 3.2 cm.
    let only_inner = {
        let mut inner = tissue_for(&mesh);
        inner.fix_nodes(&[0, 1, 2, 3, 4]).unwrap();
        inner
            .set_fixed_position(4, Vec3::new(0.02, 0.02, 0.025))
            .unwrap();
        // The centroid of the upper tetrahedron is at z = 1.25 cm; the folded one is at
        // z = 0.625 cm.
        let report = inner.resect(&Region::sphere(Vec3::new(0.02, 0.02, 0.0125), 0.001));
        assert_eq!(report.tets_removed, 1);
        inner.ray_thickness(origin, Vec3::X)
    };
    assert_eq!(only_inner.len(), 1, "{only_inner:?}");
    assert_interval(&only_inner[0], 0.108, 0.132);
}

/// Ray against an axis-aligned box by the slab method (reference for the next test).
fn slab(o: DVec3, d: DVec3, lo: DVec3, hi: DVec3) -> Option<(f64, f64)> {
    let mut t0 = 0.0_f64;
    let mut t1 = f64::INFINITY;
    for axis in 0..3 {
        if d[axis] == 0.0 {
            if o[axis] < lo[axis] || o[axis] > hi[axis] {
                return None;
            }
        } else {
            let (x, y) = (
                (lo[axis] - o[axis]) / d[axis],
                (hi[axis] - o[axis]) / d[axis],
            );
            t0 = t0.max(x.min(y));
            t1 = t1.min(x.max(y));
        }
    }
    (t1 > t0).then_some((t0, t1))
}

/// Rays through pairs of mesh nodes are the degenerate cases of the ray-tetrahedron test: they
/// run along edges, inside faces and through vertices of many tetrahedra at once. In an
/// intact block the tissue crossed must still be one interval of the length given by the box.
///
/// A ray that lies in a boundary plane of the box only grazes the tissue; there the result
/// may be the full chord or nothing, but never a part of it.
#[test]
fn rays_through_mesh_nodes_match_the_box() {
    let mut worst = 0.0_f64;
    let mut checked = 0;
    let mut grazing = 0;
    for (cells, size) in [
        ([4u32, 4, 4], Vec3::splat(0.04)),
        ([3, 5, 4], Vec3::new(0.03, 0.05, 0.04)),
    ] {
        let mesh = TetMesh::block(cells, size, Vec3::ZERO).unwrap();
        let tissue = tissue_for(&mesh);
        let hi = size.as_dvec3();
        let mut rng = ChaCha8Rng::seed_from_u64(5);
        let count = mesh.nodes().len();
        for _ in 0..1500 {
            let a = mesh.nodes()[rng.gen_range(0..count)];
            let b = mesh.nodes()[rng.gen_range(0..count)];
            if a == b {
                continue;
            }
            let direction = (b - a).normalize();
            let origin = a - direction * 0.2;
            let hits = tissue.ray_thickness(origin, direction);
            let expected = slab(
                origin.as_dvec3(),
                direction.as_dvec3().normalize(),
                DVec3::ZERO,
                hi,
            )
            .map_or(0.0, |(enter, exit)| exit - enter);
            let got = f64::from(total_thickness(&hits));
            assert!(hits.len() <= 1, "{a:?} -> {b:?}: {hits:?}");
            let in_boundary_plane =
                (0..3).any(|k| a[k] == b[k] && (a[k] == 0.0 || f64::from(a[k]) == hi[k]));
            if in_boundary_plane {
                grazing += 1;
                assert!(
                    got == 0.0 || (got - expected).abs() < 2e-6,
                    "{a:?} -> {b:?}: partial chord {got} of {expected}"
                );
                continue;
            }
            checked += 1;
            worst = worst.max((got - expected).abs());
            assert!(
                (got - expected).abs() < 2e-6,
                "{a:?} -> {b:?}: thickness {got}, box {expected}, {hits:?}"
            );
        }
    }
    println!(
        "rays through node pairs: {checked} interior, {grazing} grazing, worst error {worst:.2e} m"
    );
    assert!(checked > 1500 && grazing > 100);
}

/// The incision rule ("a tetrahedron is removed when one of its edges crosses the swept
/// surface") checked against an independent formulation: for a segment and a triangle in
/// general position, the segment crosses the triangle exactly when its ends lie on opposite
/// sides of the triangle plane and the three orientations of the segment against the triangle
/// edges have the same sign. Sweeps with a configuration too close to degenerate for that
/// formulation are skipped.
#[test]
fn incision_matches_an_orientation_based_reference() {
    fn orient(a: DVec3, b: DVec3, c: DVec3, d: DVec3) -> f64 {
        (b - a).cross(c - a).dot(d - a)
    }
    let mesh = cube(5, 0.05);
    let positions: Vec<DVec3> = mesh.nodes().iter().map(|p| p.as_dvec3()).collect();
    let mut rng = ChaCha8Rng::seed_from_u64(3);
    let mut point = |lo: f32, hi: f32| {
        Vec3::new(
            rng.gen_range(lo..hi),
            rng.gen_range(lo..hi),
            rng.gen_range(lo..hi),
        )
    };
    let mut checked = 0;
    let mut removed_total = 0;
    for trial in 0..120 {
        let a0 = point(-0.01, 0.06);
        let b0 = point(-0.01, 0.06);
        let motion = point(-0.03, 0.03);
        let sweep = BladeSweep::new(a0, b0, a0 + motion, b0 + motion);
        let triangles = sweep.triangles().map(|t| t.map(|q| q.as_dvec3()));
        let mut expected = vec![false; mesh.tets().len()];
        let mut ambiguous = false;
        for (t, tet) in mesh.tets().iter().enumerate() {
            for (i, j) in [(0, 1), (0, 2), (0, 3), (1, 2), (1, 3), (2, 3)] {
                let (s0, s1) = (positions[tet[i] as usize], positions[tet[j] as usize]);
                for [a, b, c] in triangles {
                    let sides = [orient(a, b, c, s0), orient(a, b, c, s1)];
                    let around = [
                        orient(s0, s1, a, b),
                        orient(s0, s1, b, c),
                        orient(s0, s1, c, a),
                    ];
                    // Products of three lengths of a few centimetres are of the order of
                    // 1e-5; anything below 1e-16 is rounding noise.
                    if sides.iter().chain(&around).any(|v| v.abs() < 1e-16) {
                        ambiguous = true;
                    }
                    let crosses_plane = (sides[0] > 0.0) != (sides[1] > 0.0);
                    let inside = around.iter().all(|v| *v > 0.0) || around.iter().all(|v| *v < 0.0);
                    if crosses_plane && inside {
                        expected[t] = true;
                    }
                }
            }
        }
        if ambiguous {
            continue;
        }
        let mut tissue = tissue_for(&mesh);
        let report = tissue.incise(&sweep);
        checked += 1;
        removed_total += report.tets_removed;
        assert_eq!(
            report.tets_removed as usize,
            expected.iter().filter(|e| **e).count(),
            "trial {trial}"
        );
        for (t, want) in expected.iter().enumerate() {
            assert_eq!(tissue.is_tet_removed(t), *want, "trial {trial}, tet {t}");
        }
        assert_invariants(&mesh, &tissue, "after a random incision");
    }
    println!("random incisions: {checked} sweeps checked, {removed_total} tetrahedra removed");
    assert!(checked >= 100, "only {checked} sweeps in general position");
    assert!(
        removed_total > 2000,
        "only {removed_total} tetrahedra removed"
    );
}
