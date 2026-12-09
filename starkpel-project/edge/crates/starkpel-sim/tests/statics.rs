//! Static and quasi-static checks of the XPBD tissue through the public API.
//!
//! Required tests covered here: (1, second part) analytic static solution through the public
//! API, (2) hanging block, (3) volume conservation under compression. The analytic chain of
//! required test 1 lives next to the solver kernel (`src/kernel.rs`).

mod common;

use common::{bits, nodes_where};
use glam::Vec3;
use starkpel_sim::{Material, SimConfig, StepStats, TetMesh, TissueModel, XpbdTissue};

const G: f32 = 9.81;

fn run(tissue: &mut XpbdTissue, steps: usize) -> StepStats {
    let mut last = None;
    for _ in 0..steps {
        last = Some(tissue.step().expect("step must not diverge"));
    }
    last.expect("at least one step")
}

/// A node suspended from three fixed nodes by three equal springs.
///
/// Geometry: the fixed nodes lie on a horizontal circle of radius `R` at `y = 0`; the free
/// node (the apex of a single tetrahedron) hangs on the axis at `y = -H`. The volume
/// constraint is disabled, so the only forces on the apex are gravity and the three edge
/// springs of compliance `alpha` (stiffness `1 / alpha`) and rest length `L0 = sqrt(R^2 + H^2)`.
///
/// Analytic solution: by symmetry the apex stays on the axis and moves down by `delta`. Each
/// spring then has length `L = sqrt(R^2 + (H + delta)^2)`, tension `(L - L0) / alpha`, and a
/// vertical component of that tension times `(H + delta) / L`. Equilibrium of the apex, whose
/// lumped mass is a quarter of the tetrahedron mass `m = rho V / 4`:
///
/// `3 (L - L0) / alpha * (H + delta) / L = m g`.
///
/// The left side grows monotonically with `delta`, so the equation is solved by bisection in
/// `f64`. The simulated value carries the bias of the single-pass scheme, which shrinks as the
/// square of the substep length (see the chain test in `src/kernel.rs`); the test checks that
/// convergence and a 1 % agreement at the finest setting.
#[test]
fn suspended_node_matches_the_analytic_equilibrium() {
    let radius = 0.02_f32;
    let height = 0.03_f32;
    let alpha = 5.0e-2_f32; // m/N
    let density = 1000.0_f32;
    let s60 = 0.866_025_4_f32;
    let nodes = vec![
        Vec3::new(radius, 0.0, 0.0),
        Vec3::new(-0.5 * radius, 0.0, s60 * radius),
        Vec3::new(-0.5 * radius, 0.0, -s60 * radius),
        Vec3::new(0.0, -height, 0.0),
    ];
    let mesh = TetMesh::new(nodes, vec![[0, 1, 2, 3]]).unwrap();
    let apex_mass = f64::from(density) * mesh.total_volume() / 4.0;

    let (r, h, a, g) = (
        f64::from(radius),
        f64::from(height),
        f64::from(alpha),
        f64::from(G),
    );
    let l0 = (r * r + h * h).sqrt();
    let residual = |delta: f64| {
        let l = (r * r + (h + delta) * (h + delta)).sqrt();
        3.0 * (l - l0) / a * (h + delta) / l - apex_mass * g
    };
    let (mut lo, mut hi) = (0.0_f64, 0.05_f64);
    assert!(
        residual(lo) < 0.0 && residual(hi) > 0.0,
        "bisection bracket is wrong"
    );
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        if residual(mid) > 0.0 {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let analytic = 0.5 * (lo + hi);
    // Sanity check of the derivation against the small-deflection limit
    // delta ~ alpha m g / (3 cos^2), with cos = H / L0.
    let linearised = a * apex_mass * g / (3.0 * (h / l0) * (h / l0));
    assert!(
        (analytic - linearised).abs() / linearised < 0.02,
        "{analytic} vs {linearised}"
    );

    let mut errors = Vec::new();
    for substeps in [8u32, 16, 32, 64] {
        let material = Material {
            density,
            distance_compliance: alpha,
            volume_compliance: f32::INFINITY,
            damping: 20.0,
        };
        let config = SimConfig {
            substeps,
            gravity: Vec3::new(0.0, -G, 0.0),
            ..SimConfig::default()
        };
        let mut tissue = XpbdTissue::new(&mesh, material, config).unwrap();
        assert!((f64::from(tissue.masses()[3]) - apex_mass).abs() < 1e-6 * apex_mass);
        tissue.fix_nodes(&[0, 1, 2]).unwrap();
        let stats = run(&mut tissue, 480);
        assert!(stats.kinetic_energy < 1e-12, "not settled: {stats:?}");
        let apex = tissue.positions()[3];
        let simulated = -f64::from(apex.y) - h;
        errors.push(((simulated - analytic) / analytic).abs());
        // The apex stays (nearly) on the axis; the sequential pass breaks the symmetry only
        // at the level of the scheme bias.
        assert!(f64::from(apex.x.abs().max(apex.z.abs())) < 0.05 * analytic);
    }
    let shown: Vec<String> = errors.iter().map(|e| format!("{e:.2e}")).collect();
    println!("suspended node: analytic drop {analytic:.6e} m, relative errors at 8/16/32/64 substeps {shown:?}");
    // Second-order convergence in the substep length: each halving divides the error by ~4.
    for pair in errors.windows(2) {
        assert!(
            pair[1] < pair[0] / 3.0,
            "errors do not shrink as h^2: {errors:?}"
        );
    }
    assert!(
        errors[3] < 1.0e-2,
        "relative error at 64 substeps: {errors:?}"
    );
}

/// Same set-up with the wrong mass (density doubled) must be far from the analytic value of
/// the nominal density: guards against a comparison that accepts anything.
#[test]
fn suspended_node_is_sensitive_to_the_density() {
    let mesh = TetMesh::new(
        vec![
            Vec3::new(0.02, 0.0, 0.0),
            Vec3::new(-0.01, 0.0, 0.017_320_5),
            Vec3::new(-0.01, 0.0, -0.017_320_5),
            Vec3::new(0.0, -0.03, 0.0),
        ],
        vec![[0, 1, 2, 3]],
    )
    .unwrap();
    let mut drops = Vec::new();
    for density in [1000.0_f32, 2000.0] {
        let material = Material {
            density,
            distance_compliance: 5.0e-2,
            volume_compliance: f32::INFINITY,
            damping: 20.0,
        };
        let config = SimConfig {
            substeps: 64,
            gravity: Vec3::new(0.0, -G, 0.0),
            ..SimConfig::default()
        };
        let mut tissue = XpbdTissue::new(&mesh, material, config).unwrap();
        tissue.fix_nodes(&[0, 1, 2]).unwrap();
        run(&mut tissue, 480);
        drops.push(-tissue.positions()[3].y - 0.03);
    }
    let ratio = drops[1] / drops[0];
    assert!(
        (1.9..2.1).contains(&ratio),
        "doubling the mass must double the drop: {drops:?}"
    );
}

struct HangingBlock {
    max_displacement: f32,
    mirror_x: f32,
    mirror_z: f32,
    exchange_xz: f32,
    last_stats: StepStats,
}

/// Block of `n^3` cells hanging from its top face; returns symmetry defects of the settled
/// displacement field.
fn hang_block(n: u32, substeps: u32) -> HangingBlock {
    let size = 0.04_f32;
    let cells = [n, n, n];
    let mesh = TetMesh::block(
        cells,
        Vec3::splat(size),
        Vec3::new(-size / 2.0, 0.0, -size / 2.0),
    )
    .unwrap();
    let material = Material {
        density: 1000.0,
        distance_compliance: 2.0e-2,
        volume_compliance: 1.0e-12,
        damping: 15.0,
    };
    let config = SimConfig {
        substeps,
        gravity: Vec3::new(0.0, -G, 0.0),
        ..SimConfig::default()
    };
    let mut tissue = XpbdTissue::new(&mesh, material, config).unwrap();
    let top = nodes_where(&mesh, |p| p.y > size - 1e-6);
    assert_eq!(top.len(), ((n + 1) * (n + 1)) as usize);
    tissue.fix_nodes(&top).unwrap();
    let top_before: Vec<Vec3> = top
        .iter()
        .map(|&i| tissue.positions()[i as usize])
        .collect();

    // 5 s of simulated time; with a damping rate of 15 1/s the transient is long gone.
    let mut energy_after_first_second = 0.0;
    for step in 0..600 {
        let stats = tissue.step().expect("the hanging block must not diverge");
        assert!(stats.max_stretch.is_finite());
        if step == 119 {
            energy_after_first_second = stats.kinetic_energy;
        }
    }
    let before = tissue.positions().to_vec();
    let last_stats = run(&mut tissue, 60);

    // Converged: no kinetic energy left and no drift over the last half second. The energy
    // scale of the problem is the weight (0.064 kg * g) times the sag (~0.5 mm): ~3e-4 J.
    assert!(
        last_stats.kinetic_energy < 1e-10,
        "kinetic energy {}",
        last_stats.kinetic_energy
    );
    assert!(last_stats.kinetic_energy <= energy_after_first_second.max(1e-12));
    let drift = tissue
        .positions()
        .iter()
        .zip(&before)
        .map(|(a, b)| (*a - *b).length())
        .fold(0.0_f32, f32::max);
    assert!(drift < 1e-7, "still moving: {drift} m in 0.5 s");

    // No NaN anywhere and the fixed nodes are bit-for-bit where they were.
    assert!(tissue.positions().iter().all(|p| p.is_finite()));
    assert!(tissue.velocities().iter().all(|v| v.is_finite()));
    let top_after: Vec<Vec3> = top
        .iter()
        .map(|&i| tissue.positions()[i as usize])
        .collect();
    assert_eq!(bits(&top_after), bits(&top_before), "fixed nodes moved");

    let displacement = |i: u32, j: u32, k: u32| {
        let node = TetMesh::block_node(cells, i, j, k) as usize;
        tissue.positions()[node] - tissue.rest_positions()[node]
    };
    let mut out = HangingBlock {
        max_displacement: 0.0,
        mirror_x: 0.0,
        mirror_z: 0.0,
        exchange_xz: 0.0,
        last_stats,
    };
    for k in 0..=n {
        for j in 0..=n {
            // Every free layer sags, and lower layers sag more than the layer above them.
            let here = displacement(n / 2, j, n / 2).y;
            if j < n {
                assert!(here < 0.0, "layer {j} did not move down: {here}");
                assert!(
                    here < displacement(n / 2, j + 1, n / 2).y,
                    "sag is not monotone at {j}"
                );
            }
            for i in 0..=n {
                let d = displacement(i, j, k);
                out.max_displacement = out.max_displacement.max(d.length());
                let mx = displacement(n - i, j, k);
                out.mirror_x = out
                    .mirror_x
                    .max((d - Vec3::new(-mx.x, mx.y, mx.z)).length());
                let mz = displacement(i, j, n - k);
                out.mirror_z = out
                    .mirror_z
                    .max((d - Vec3::new(mz.x, mz.y, -mz.z)).length());
                let ex = displacement(k, j, i);
                out.exchange_xz = out
                    .exchange_xz
                    .max((d - Vec3::new(ex.z, ex.y, ex.x)).length());
            }
        }
    }
    out
}

/// Required test 2: a block hanging from its top face under gravity converges, is symmetric,
/// produces no NaN and leaves the fixed nodes untouched.
///
/// Symmetry. With an even number of cells the test block is symmetric under reflection in its
/// two vertical mid-planes and under the exchange of the x and z axes, and so are the load and
/// the boundary conditions; the exact static solution therefore has those symmetries. The
/// solver does one Gauss-Seidel pass per substep in a fixed constraint order that is *not*
/// symmetric, which leaves a defect proportional to the square of the substep length (the same
/// bias as in the chain test). The test checks that the defect is small against the sag and
/// that it falls by about 16 when the substep length is divided by 4. Measured in this
/// container (printed by the test): sag 0.53 mm and a largest defect of 4.7 % of the sag at
/// 8 substeps; sag 0.49 mm and a largest defect of 0.36 % of the sag at 32 substeps.
#[test]
fn hanging_block_converges_and_is_symmetric() {
    let coarse = hang_block(4, 8);
    let fine = hang_block(4, 32);
    for (label, result) in [("8 substeps", &coarse), ("32 substeps", &fine)] {
        // The sag has the expected order of magnitude: a fraction of a millimetre.
        assert!(
            (2.0e-4..1.0e-3).contains(&result.max_displacement),
            "{label}: max displacement {}",
            result.max_displacement
        );
        assert!(result.last_stats.max_stretch > 1.0 && result.last_stats.max_stretch < 1.1);
        assert!(!result.last_stats.overstretch);
    }
    let defect = |r: &HangingBlock| r.mirror_x.max(r.mirror_z).max(r.exchange_xz);
    for (label, r) in [("8 substeps", &coarse), ("32 substeps", &fine)] {
        println!(
            "hanging block, {label}: sag {:.4e} m, defects mirror-x {:.3e} mirror-z {:.3e} exchange {:.3e} m, kinetic energy {:.2e} J",
            r.max_displacement, r.mirror_x, r.mirror_z, r.exchange_xz, r.last_stats.kinetic_energy
        );
    }
    assert!(
        defect(&coarse) < 0.12 * coarse.max_displacement,
        "8 substeps: defect {} vs sag {}",
        defect(&coarse),
        coarse.max_displacement
    );
    assert!(
        defect(&fine) < 0.01 * fine.max_displacement,
        "32 substeps: defect {} vs sag {}",
        defect(&fine),
        fine.max_displacement
    );
    assert!(
        defect(&fine) < defect(&coarse) / 8.0,
        "the symmetry defect does not shrink as h^2: {} -> {}",
        defect(&coarse),
        defect(&fine)
    );
}

struct Compression {
    relative_volume_change: f64,
    max_tet_volume_error: f32,
}

/// Squeezes a block between two rigid plates (all nodes of the bottom and top faces are
/// kinematic) by 15 % of its height over one second and lets it settle.
fn compress_block(volume_compliance: f32, substeps: u32) -> Compression {
    let n = 6u32;
    let size = 0.03_f32;
    let mesh = TetMesh::block([n, n, n], Vec3::splat(size), Vec3::ZERO).unwrap();
    let material = Material {
        density: 1000.0,
        distance_compliance: 5.0e-2,
        volume_compliance,
        damping: 10.0,
    };
    let config = SimConfig {
        substeps,
        ..SimConfig::default()
    };
    let mut tissue = XpbdTissue::new(&mesh, material, config).unwrap();
    let bottom = nodes_where(&mesh, |p| p.y < 1e-6);
    let top = nodes_where(&mesh, |p| p.y > size - 1e-6);
    tissue.fix_nodes(&bottom).unwrap();
    tissue.fix_nodes(&top).unwrap();
    let rest_volume = tissue.live_volume();
    assert!((rest_volume - mesh.total_volume()).abs() < 1e-12);

    let mut stats = None;
    for step in 0..480 {
        if step < 120 {
            let travel = 0.15 * size * (step + 1) as f32 / 120.0;
            for &node in &top {
                let rest = tissue.rest_positions()[node as usize];
                tissue
                    .set_fixed_position(node, rest - Vec3::new(0.0, travel, 0.0))
                    .unwrap();
            }
        }
        stats = Some(tissue.step().expect("compression must not diverge"));
    }
    let stats = stats.unwrap();
    assert!(stats.kinetic_energy < 1e-10, "not settled: {stats:?}");
    // The plates really are 15 % closer.
    let gap = top
        .iter()
        .map(|&i| tissue.positions()[i as usize].y)
        .fold(f32::MIN, f32::max);
    assert!((gap - 0.85 * size).abs() < 1e-6);
    Compression {
        relative_volume_change: (tissue.live_volume() - rest_volume) / rest_volume,
        max_tet_volume_error: stats.max_volume_error,
    }
}

/// Required test 3: volume conservation under compression with zero volume compliance.
///
/// Tolerance. A rigid constraint is only satisfied exactly by a converged solver. This scheme
/// does a single Gauss-Seidel pass per substep, so at rest every substep the edge springs
/// (which want to keep the block squashed) undo a part of the volume correction that is
/// proportional to the square of the substep length. The residual is therefore expected to
/// fall by about 4 when the substeps double, and that is asserted. Measured in this container
/// for a 15 % compression (printed by the test): total volume change -0.48 % at 16 substeps
/// and -0.11 % at 32, against -12.4 % with the volume constraint disabled. The bound of 0.3 %
/// at 32 substeps leaves a factor of about 3 over the measured value and is 40 times smaller
/// than the unconstrained loss.
#[test]
fn rigid_volume_constraint_conserves_volume_under_compression() {
    let unconstrained = compress_block(f32::INFINITY, 32);
    assert!(
        unconstrained.relative_volume_change < -0.10,
        "control: without the constraint the block must lose volume, got {}",
        unconstrained.relative_volume_change
    );

    let coarse = compress_block(0.0, 16);
    let fine = compress_block(0.0, 32);
    println!(
        "15 % compression, relative volume change: disabled {:.4e}, rigid at 16 substeps {:.4e}, rigid at 32 substeps {:.4e}; max per-tet error {:.3e} / {:.3e} / {:.3e}",
        unconstrained.relative_volume_change,
        coarse.relative_volume_change,
        fine.relative_volume_change,
        unconstrained.max_tet_volume_error,
        coarse.max_tet_volume_error,
        fine.max_tet_volume_error
    );
    assert!(
        fine.relative_volume_change.abs() < 3.0e-3,
        "volume changed by {} with a rigid volume constraint",
        fine.relative_volume_change
    );
    assert!(
        fine.relative_volume_change.abs() < coarse.relative_volume_change.abs() / 2.5,
        "the residual does not shrink with the substep length: {} -> {}",
        coarse.relative_volume_change,
        fine.relative_volume_change
    );
    assert!(coarse.relative_volume_change.abs() < 1.0e-2);
    // Element by element the residual is larger (the kinematic plates fight the constraint in
    // the layers next to them) but stays far below the unconstrained case.
    assert!(
        fine.max_tet_volume_error < 0.05,
        "{}",
        fine.max_tet_volume_error
    );
    assert!(
        unconstrained.max_tet_volume_error > 0.15,
        "{}",
        unconstrained.max_tet_volume_error
    );
}

/// A soft (non-zero) volume compliance must sit between the rigid and the disabled cases:
/// checks that the compliance value is actually used.
#[test]
fn volume_compliance_orders_the_volume_loss() {
    let rigid = compress_block(0.0, 32).relative_volume_change.abs();
    let soft = compress_block(1.0e-11, 32).relative_volume_change.abs();
    let off = compress_block(f32::INFINITY, 32)
        .relative_volume_change
        .abs();
    println!("15 % compression, |relative volume change|: rigid {rigid:.4e}, compliance 1e-11 {soft:.4e}, disabled {off:.4e}");
    assert!(
        rigid < soft && soft < off,
        "rigid {rigid}, soft {soft}, disabled {off}"
    );
    assert!(
        soft > 5.0 * rigid,
        "a compliant constraint must give way: {soft} vs {rigid}"
    );
}
