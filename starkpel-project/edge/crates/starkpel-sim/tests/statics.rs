//! Static and quasi-static checks of the XPBD tissue through the public API.
//!
//! Required tests covered here: (1, second part) analytic static solution through the public
//! API, (2) hanging block, (3) volume conservation under compression. The analytic chain of
//! required test 1 lives next to the solver kernel (`src/kernel.rs`).

mod common;

use common::{bits, nodes_where, tet_volume};
use glam::{DVec3, Vec3};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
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

// ----- rest state, conservation and reported quantities --------------------------------------

/// The undeformed configuration is an exact fixed point of the solver: without external
/// forces nothing moves, bit for bit, however long it runs. This needs the rest lengths and
/// rest volumes to be the very `f32` values that the solver computes from the rest positions
/// (a rest volume rounded from `f64` leaves a residual of one unit in the last place that
/// keeps every node creeping).
///
/// Checked on regular blocks, on a block far from the origin (where a unit in the last place
/// is larger) and on an irregular mesh, with and without damping.
#[test]
fn rest_configuration_is_a_bit_exact_fixed_point() {
    let mut rng = ChaCha8Rng::seed_from_u64(17);
    let mut meshes = vec![
        TetMesh::block([4, 4, 4], Vec3::splat(0.04), Vec3::ZERO).unwrap(),
        TetMesh::block([3, 5, 4], Vec3::new(0.031, 0.047, 0.043), Vec3::ZERO).unwrap(),
        TetMesh::block([4, 4, 4], Vec3::splat(0.073), Vec3::new(1.3, -0.7, 2.1)).unwrap(),
    ];
    // An irregular mesh: every node of a block moved by up to a fifth of a cell.
    let regular = TetMesh::block([4, 4, 4], Vec3::splat(0.04), Vec3::ZERO).unwrap();
    let jittered: Vec<Vec3> = regular
        .nodes()
        .iter()
        .map(|p| {
            *p + Vec3::new(
                rng.gen_range(-0.002..0.002),
                rng.gen_range(-0.002..0.002),
                rng.gen_range(-0.002..0.002),
            )
        })
        .collect();
    meshes.push(TetMesh::new(jittered, regular.tets().to_vec()).unwrap());

    for (index, mesh) in meshes.iter().enumerate() {
        for damping in [0.0, 2.0] {
            let material = Material {
                damping,
                ..Material::default()
            };
            let mut tissue = XpbdTissue::new(mesh, material, SimConfig::default()).unwrap();
            let rest_hash = tissue.state_hash();
            for step in 0..240 {
                let stats = tissue.step().unwrap();
                assert_eq!(
                    tissue.state_hash(),
                    rest_hash,
                    "mesh {index}, damping {damping}: the state moved at step {step}"
                );
                assert_eq!(stats.kinetic_energy, 0.0);
                assert_eq!(stats.max_distance_error, 0.0);
                assert_eq!(stats.max_volume_error, 0.0);
                assert_eq!(stats.max_stretch, 1.0);
            }
            assert_eq!(bits(tissue.positions()), bits(mesh.nodes()));
            assert!(tissue.velocities().iter().all(|v| *v == Vec3::ZERO));
        }
    }
}

/// Total mass, linear momentum, angular momentum about the origin and their scales.
struct Momenta {
    linear: DVec3,
    angular: DVec3,
    linear_scale: f64,
    angular_scale: f64,
}

fn momenta(tissue: &XpbdTissue) -> Momenta {
    let mut out = Momenta {
        linear: DVec3::ZERO,
        angular: DVec3::ZERO,
        linear_scale: 0.0,
        angular_scale: 0.0,
    };
    for i in 0..tissue.node_count() {
        let m = f64::from(tissue.masses()[i]);
        let x = tissue.positions()[i].as_dvec3();
        let v = tissue.velocities()[i].as_dvec3();
        out.linear += m * v;
        out.angular += m * x.cross(v);
        out.linear_scale += m * v.length();
        out.angular_scale += m * x.length() * v.length();
    }
    out
}

/// Largest relative drift of the linear and of the angular momentum over one second of free
/// motion of a block that was deformed with two grabs and then released.
fn momentum_drift(substeps: u32) -> (f64, f64) {
    let mesh = TetMesh::block([4, 4, 4], Vec3::splat(0.04), Vec3::ZERO).unwrap();
    let material = Material {
        damping: 0.0,
        ..Material::default()
    };
    let config = SimConfig {
        substeps,
        ..SimConfig::default()
    };
    let mut tissue = XpbdTissue::new(&mesh, material, config).unwrap();
    let a = tissue.grab_begin(Vec3::ZERO, 0.015).unwrap();
    let b = tissue.grab_begin(Vec3::splat(0.04), 0.015).unwrap();
    tissue
        .grab_move(a, Vec3::new(-0.004, 0.003, 0.001))
        .unwrap();
    tissue.grab_move(b, Vec3::new(0.045, 0.038, 0.046)).unwrap();
    run(&mut tissue, 20);
    assert_eq!(tissue.release_all_grabs(), 2);
    tissue.step().unwrap();
    let start = momenta(&tissue);
    assert!(start.linear_scale > 1e-5, "the block must be moving");
    let mut worst = (0.0_f64, 0.0_f64);
    for _ in 0..120 {
        tissue.step().unwrap();
        let now = momenta(&tissue);
        worst.0 = worst
            .0
            .max((now.linear - start.linear).length() / start.linear_scale);
        worst.1 = worst
            .1
            .max((now.angular - start.angular).length() / start.angular_scale);
    }
    worst
}

/// Without external forces, kinematic nodes or damping, the constraint projections are
/// internal forces: they must not change the linear momentum, and the angular momentum only
/// through the error of the scheme.
///
/// Linear momentum: every projection moves its nodes by `w_i * dlambda * grad_i` with gradients
/// that add up to zero, so the total momentum only changes by `f32` rounding. Angular
/// momentum: a position-based integrator derives the velocity from the displacement over a
/// substep, which conserves the angular momentum to first order in the substep length only
/// (declared limit). The drifts, relative to `sum m |v|` and `sum m |x| |v|` at release, are
/// printed; the bounds leave a factor of about 10 over the values measured in this container.
#[test]
fn momentum_is_conserved_without_external_forces() {
    let coarse = momentum_drift(4);
    let medium = momentum_drift(8);
    let fine = momentum_drift(32);
    println!(
        "free block, 1 s, relative drift linear / angular: 4 substeps {:.2e} / {:.2e}, 8 substeps {:.2e} / {:.2e}, 32 substeps {:.2e} / {:.2e}",
        coarse.0, coarse.1, medium.0, medium.1, fine.0, fine.1
    );
    for (substeps, drift) in [(4, coarse), (8, medium), (32, fine)] {
        assert!(
            drift.0 < 3.0e-4,
            "{substeps} substeps: linear momentum drifted by {}",
            drift.0
        );
        assert!(
            drift.1 < 2.5e-2,
            "{substeps} substeps: angular momentum drifted by {}",
            drift.1
        );
    }
    assert!(
        fine.1 < coarse.1,
        "the angular drift must shrink with the substep length: {} -> {}",
        coarse.1,
        fine.1
    );
}

/// A free block in a uniform gravity field falls as a rigid body: after `n` steps every node
/// has the velocity `g n dt`, the block has not deformed, and the reported kinetic energy is
/// `M (g n dt)^2 / 2` with `M = density * volume`.
#[test]
fn falling_block_reports_half_m_v_squared() {
    let mesh = TetMesh::block([3, 3, 3], Vec3::splat(0.03), Vec3::ZERO).unwrap();
    let material = Material {
        damping: 0.0,
        ..Material::default()
    };
    let config = SimConfig {
        gravity: Vec3::new(0.0, -G, 0.0),
        ..SimConfig::default()
    };
    let mut tissue = XpbdTissue::new(&mesh, material, config).unwrap();
    let steps = 60;
    let stats = run(&mut tissue, steps);
    let speed = f64::from(G) * steps as f64 / 120.0;
    // The block ends 1.2 m below the origin, where one unit in the last place of an `f32`
    // coordinate over one substep is a velocity of about 1e-4 m/s: that is the noise floor.
    for v in tissue.velocities() {
        assert!(
            (f64::from(v.y) + speed).abs() < 1e-3 && v.x.abs() < 1e-3 && v.z.abs() < 1e-3,
            "velocity {v:?}, expected -{speed} along y"
        );
    }
    let mass = f64::from(material.density) * mesh.total_volume();
    let expected = 0.5 * mass * speed * speed;
    println!(
        "free fall for 0.5 s: kinetic energy {:.6e} J, M v^2 / 2 = {expected:.6e} J; max edge error {:.2e}",
        stats.kinetic_energy, stats.max_distance_error
    );
    assert!(
        (f64::from(stats.kinetic_energy) - expected).abs() < 1e-3 * expected,
        "kinetic energy {} instead of {expected}",
        stats.kinetic_energy
    );
    assert!(
        stats.max_distance_error < 1e-3 && stats.max_volume_error < 1e-3,
        "{stats:?}"
    );
}

/// The reported errors are magnitudes: a block shrunk uniformly to 80 % (all nodes
/// kinematic) has every edge at 0.8 of its rest length and every tetrahedron at `0.8^3` of
/// its rest volume, and nothing is over-stretched.
#[test]
fn step_statistics_report_compression() {
    let mesh = TetMesh::block([3, 3, 3], Vec3::splat(0.03), Vec3::ZERO).unwrap();
    let mut tissue = XpbdTissue::new(&mesh, Material::default(), SimConfig::default()).unwrap();
    let all: Vec<u32> = (0..mesh.nodes().len() as u32).collect();
    tissue.fix_nodes(&all).unwrap();
    for &node in &all {
        let rest = tissue.rest_positions()[node as usize];
        tissue.set_fixed_position(node, rest * 0.8).unwrap();
    }
    let stats = tissue.step().unwrap();
    assert!(
        (stats.max_distance_error - 0.2).abs() < 1e-5,
        "{}",
        stats.max_distance_error
    );
    assert!(
        (stats.max_stretch - 0.8).abs() < 1e-5,
        "{}",
        stats.max_stretch
    );
    assert!(
        (stats.max_volume_error - 0.488).abs() < 1e-5,
        "{}",
        stats.max_volume_error
    );
    assert_eq!((stats.overstretched_edges, stats.overstretch), (0, false));
    assert_eq!(stats.kinetic_energy, 0.0);

    // Stretched to 160 % instead, every edge is over the default limit of 1.5.
    for &node in &all {
        let rest = tissue.rest_positions()[node as usize];
        tissue.set_fixed_position(node, rest * 1.6).unwrap();
    }
    let stats = tissue.step().unwrap();
    assert!((stats.max_distance_error - 0.6).abs() < 1e-5);
    assert!((stats.max_stretch - 1.6).abs() < 1e-5);
    assert!((stats.max_volume_error - 3.096).abs() < 1e-4);
    assert_eq!(stats.overstretched_edges as usize, tissue.live_edge_count());
    assert!(stats.overstretch);
}

/// Stability inside the supported range: a block hanging from its top face under gravity,
/// for the extreme material values that the case manifest accepts and for rigid constraints
/// at the lowest quality. No step diverges and no tetrahedron inverts.
///
/// What is NOT covered is listed in the README: with one substep of 1/30 s the same block
/// inverts elements, because the free-fall distance of one substep (`g h^2`) exceeds the
/// element size.
#[test]
fn supported_settings_stay_stable_under_gravity() {
    let cases: [(&str, f32, f32, f32, f32, u32); 6] = [
        // label, density, distance compliance, volume compliance, damping, substeps
        ("defaults at low quality", 1000.0, 1.0e-2, 1.0e-13, 2.0, 4),
        (
            "rigid edges and volumes, no damping",
            1000.0,
            0.0,
            0.0,
            0.0,
            4,
        ),
        (
            "rigid volumes, soft edges, no damping",
            1000.0,
            5.0e-2,
            0.0,
            0.0,
            8,
        ),
        ("softest values of the manifest", 1000.0, 1.0, 1.0, 2.0, 8),
        ("heavy", 1.0e5, 1.0e-2, 1.0e-13, 2.0, 8),
        ("light", 1.0e-3, 1.0e-2, 1.0e-13, 2.0, 8),
    ];
    let n = 5u32;
    let size = 0.03_f32;
    let mesh = TetMesh::block([n, n, n], Vec3::splat(size), Vec3::ZERO).unwrap();
    let top = nodes_where(&mesh, |p| p.y > size - 1e-6);
    for (label, density, distance_compliance, volume_compliance, damping, substeps) in cases {
        let material = Material {
            density,
            distance_compliance,
            volume_compliance,
            damping,
        };
        let config = SimConfig {
            substeps,
            gravity: Vec3::new(0.0, -G, 0.0),
            ..SimConfig::default()
        };
        let mut tissue = XpbdTissue::new(&mesh, material, config).unwrap();
        tissue.fix_nodes(&top).unwrap();
        let mut worst_stretch = 0.0_f32;
        for step in 0..360 {
            let stats = tissue
                .step()
                .unwrap_or_else(|e| panic!("{label}: step {step} failed: {e}"));
            worst_stretch = worst_stretch.max(stats.max_stretch);
        }
        let inverted = mesh
            .tets()
            .iter()
            .filter(|tet| tet_volume(tet.map(|i| tissue.positions()[i as usize].as_dvec3())) <= 0.0)
            .count();
        println!("{label}: worst stretch {worst_stretch:.3}, inverted tetrahedra {inverted}");
        assert_eq!(inverted, 0, "{label}: inverted tetrahedra");
        assert!(worst_stretch.is_finite(), "{label}");
    }
}
