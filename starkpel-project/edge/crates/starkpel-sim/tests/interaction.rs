//! Grabbing, kinematic nodes, divergence handling and the plug-in interface.
//!
//! Required test covered here: (10) grab — pulled nodes approach their targets, fixed nodes do
//! not move, the tissue comes back close to rest after release, over-stretch is flagged.

mod common;

use common::{assert_invariants, bits, nodes_where};
use glam::Vec3;
use starkpel_sim::{
    GrabId, Material, Quality, Region, SimConfig, SimError, StepStats, TetMesh, TissueModel,
    XpbdTissue,
};

const SIZE: f32 = 0.03;
const CELLS: [u32; 3] = [6, 6, 6];

/// 3 cm block of 5 mm cells with its bottom face clamped.
fn clamped_block() -> (TetMesh, XpbdTissue, Vec<u32>) {
    let mesh = TetMesh::block(CELLS, Vec3::splat(SIZE), Vec3::ZERO).unwrap();
    let mut tissue = XpbdTissue::new(&mesh, Material::default(), SimConfig::default()).unwrap();
    let bottom = nodes_where(&mesh, |p| p.y < 1e-6);
    tissue.fix_nodes(&bottom).unwrap();
    (mesh, tissue, bottom)
}

fn run(tissue: &mut XpbdTissue, steps: usize) -> StepStats {
    let mut last = None;
    for _ in 0..steps {
        last = Some(tissue.step().expect("step must not diverge"));
    }
    last.expect("at least one step")
}

fn max_displacement(tissue: &XpbdTissue) -> f32 {
    tissue
        .positions()
        .iter()
        .zip(tissue.rest_positions())
        .map(|(a, b)| (*a - *b).length())
        .fold(0.0_f32, f32::max)
}

/// Required test 10.
#[test]
fn grab_pulls_towards_the_target_and_releases_back_to_rest() {
    let (mesh, mut tissue, bottom) = clamped_block();
    let bottom_before: Vec<Vec3> = bottom
        .iter()
        .map(|&i| tissue.positions()[i as usize])
        .collect();
    let centre = Vec3::new(SIZE / 2.0, SIZE, SIZE / 2.0);
    let radius = 0.008;

    let id = tissue
        .grab_begin(centre, radius)
        .expect("there are nodes within the radius");
    assert_eq!(tissue.grab_count(), 1);
    let grabbed = tissue.grab_targets(id).unwrap();
    // Exactly the dynamic nodes strictly inside the radius are taken.
    let expected: Vec<u32> = nodes_where(&mesh, |p| (p - centre).length() < radius);
    assert_eq!(
        grabbed.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        expected
    );
    assert!(grabbed.len() >= 5, "only {} nodes grabbed", grabbed.len());
    // Before moving, every target is the node itself: grabbing alone exerts no force.
    for (node, target) in &grabbed {
        assert_eq!(*target, tissue.positions()[*node as usize]);
    }
    let still = run(&mut tissue, 5);
    assert!(max_displacement(&tissue) < 1e-7 && still.max_grab_distance < 1e-7);

    // Pull 2.4 mm up and 1.8 mm sideways (3 mm in total, 60 % of a cell).
    let pull = Vec3::new(0.0018, 0.0024, 0.0);
    tissue.grab_move(id, centre + pull).unwrap();
    let targets = tissue.grab_targets(id).unwrap();
    let centre_node = TetMesh::block_node(CELLS, 3, 6, 3);
    let mut first = None;
    let mut last = None;
    for step in 0..180 {
        let stats = tissue.step().unwrap();
        if step == 0 {
            first = Some(stats);
        }
        last = Some(stats);
    }
    let (first, last) = (first.unwrap(), last.unwrap());
    assert!(last.kinetic_energy < 1e-9, "not settled: {last:?}");
    assert!(last.max_grab_distance < first.max_grab_distance.max(pull.length()));
    for (node, target) in &targets {
        let p = tissue.positions()[*node as usize];
        let rest = tissue.rest_positions()[*node as usize];
        // Every grabbed node ends closer to its target than where it started (the start is
        // exactly one pull away), and moved in the direction of the pull.
        assert!(
            (p - *target).length() < 0.9 * pull.length(),
            "node {node} is {} m from its target",
            (p - *target).length()
        );
        assert!(
            (p - rest).dot(pull) > 0.0,
            "node {node} moved against the pull"
        );
    }
    // The node at the grab centre has weight 1 and gets within 5 % of the pull length
    // (attachments are solved last in every substep; measured here: 1.3 %).
    let (_, centre_target) = targets.iter().find(|(n, _)| *n == centre_node).unwrap();
    let gap = (tissue.positions()[centre_node as usize] - *centre_target).length();
    println!(
        "grab: pull {:.2e} m, centre node gap {gap:.2e} m, largest gap {:.2e} m, max stretch {:.3}",
        pull.length(),
        last.max_grab_distance,
        last.max_stretch
    );
    assert!(
        gap < 0.05 * pull.length(),
        "centre node is {gap} m from its target"
    );
    // The reported distance is the largest gap over the grabbed nodes.
    let worst = targets
        .iter()
        .map(|(n, t)| (tissue.positions()[*n as usize] - *t).length())
        .fold(0.0_f32, f32::max);
    assert_eq!(last.max_grab_distance, worst);
    // A moderate pull does not trip the stretch limit.
    assert!(
        !last.overstretch && last.overstretched_edges == 0,
        "{last:?}"
    );
    assert!(last.max_stretch < tissue.config().stretch_limit);

    // The clamped face is bit-for-bit where it was.
    let bottom_now: Vec<Vec3> = bottom
        .iter()
        .map(|&i| tissue.positions()[i as usize])
        .collect();
    assert_eq!(bits(&bottom_now), bits(&bottom_before));
    assert_invariants(&mesh, &tissue, "while pulling");

    // Release: the tissue returns to (nearly) its rest shape.
    let deformed = max_displacement(&tissue);
    assert!(
        deformed > 0.9 * pull.length(),
        "the pull did not deform the block ({deformed} m)"
    );
    assert!(tissue.grab_end(id));
    assert!(!tissue.grab_end(id), "ending twice must report false");
    assert_eq!(tissue.grab_count(), 0);
    let settled = run(&mut tissue, 360);
    let residual = max_displacement(&tissue);
    assert!(
        residual < 1e-5,
        "residual displacement {residual} m after release"
    );
    assert!(residual < 1e-2 * deformed);
    assert!(settled.max_grab_distance == 0.0 && settled.kinetic_energy < 1e-10);
    let bottom_now: Vec<Vec3> = bottom
        .iter()
        .map(|&i| tissue.positions()[i as usize])
        .collect();
    assert_eq!(bits(&bottom_now), bits(&bottom_before));
}

/// Pulling far beyond the stretch limit raises the over-stretch warning (and nothing tears).
#[test]
fn overstretch_is_flagged() {
    let (mesh, mut tissue, _) = clamped_block();
    let centre = Vec3::new(SIZE / 2.0, SIZE, SIZE / 2.0);
    let id = tissue.grab_begin(centre, 0.008).unwrap();
    let live_before = tissue.live_tet_count();

    tissue
        .grab_move(id, centre + Vec3::new(0.0, 0.002, 0.0))
        .unwrap();
    let gentle = run(&mut tissue, 120);
    assert!(!gentle.overstretch, "{gentle:?}");

    // One block height upwards.
    tissue
        .grab_move(id, centre + Vec3::new(0.0, SIZE, 0.0))
        .unwrap();
    let hard = run(&mut tissue, 120);
    assert!(hard.overstretch, "{hard:?}");
    assert!(hard.overstretched_edges > 0);
    assert!(hard.max_stretch > tissue.config().stretch_limit);
    // Tearing is not modelled: no element disappears and the surface is unchanged.
    assert_eq!(tissue.live_tet_count(), live_before);
    assert_eq!(tissue.surface_version(), 0);
    assert_invariants(&mesh, &tissue, "over-stretched");

    // The limit is configurable: with a very high limit the same state is not flagged.
    let config = SimConfig {
        stretch_limit: 50.0,
        ..*tissue.config()
    };
    tissue.set_config(config).unwrap();
    let relaxed_limit = tissue.step().unwrap();
    assert!(!relaxed_limit.overstretch && relaxed_limit.max_stretch > 1.5);
    // And a limit below the current stretch flags it again.
    tissue
        .set_config(SimConfig {
            stretch_limit: 1.2,
            ..config
        })
        .unwrap();
    assert!(tissue.step().unwrap().overstretch);
}

#[test]
fn grab_edge_cases() {
    let (mesh, mut tissue, bottom) = clamped_block();

    // Nothing within reach, or unusable arguments: no grab is created.
    assert!(tissue.grab_begin(Vec3::splat(1.0), 0.01).is_none());
    assert!(tissue.grab_begin(Vec3::splat(0.015), 0.0).is_none());
    assert!(tissue.grab_begin(Vec3::splat(0.015), -1.0).is_none());
    assert!(tissue.grab_begin(Vec3::splat(0.015), f32::NAN).is_none());
    assert!(tissue
        .grab_begin(Vec3::new(f32::INFINITY, 0.0, 0.0), 0.01)
        .is_none());
    // Only clamped nodes within reach: they cannot be grabbed.
    assert!(tissue
        .grab_begin(Vec3::new(0.015, -0.002, 0.015), 0.0025)
        .is_none());
    assert_eq!(tissue.grab_count(), 0);

    // Unknown ids are reported.
    assert_eq!(
        tissue.grab_move(GrabId(7), Vec3::ZERO),
        Err(SimError::UnknownGrab(7))
    );
    assert!(!tissue.grab_end(GrabId(7)));

    // Two simultaneous grabs get distinct ids and are independent.
    let left = tissue
        .grab_begin(Vec3::new(0.005, SIZE, 0.015), 0.006)
        .unwrap();
    let right = tissue
        .grab_begin(Vec3::new(0.025, SIZE, 0.015), 0.006)
        .unwrap();
    assert_ne!(left, right);
    assert_eq!(tissue.grab_ids(), vec![left, right]);
    assert!(tissue
        .grab_move(left, Vec3::new(f32::NAN, 0.0, 0.0))
        .is_err());
    tissue
        .grab_move(left, Vec3::new(0.0, SIZE + 0.004, 0.015))
        .unwrap();
    tissue
        .grab_move(right, Vec3::new(0.03, SIZE + 0.004, 0.015))
        .unwrap();
    run(&mut tissue, 60);
    let left_node = TetMesh::block_node(CELLS, 1, 6, 3) as usize;
    let right_node = TetMesh::block_node(CELLS, 5, 6, 3) as usize;
    assert!(tissue.positions()[left_node].x < mesh.nodes()[left_node].x - 1e-3);
    assert!(tissue.positions()[right_node].x > mesh.nodes()[right_node].x + 1e-3);
    assert!(tissue.grab_end(left));
    assert_eq!(tissue.grab_ids(), vec![right]);
    // Ids are not reused.
    let again = tissue
        .grab_begin(Vec3::new(0.005, SIZE, 0.015), 0.006)
        .unwrap();
    assert!(again != left && again != right);
    assert_eq!(tissue.release_all_grabs(), 2);
    assert_eq!(tissue.release_all_grabs(), 0);

    // Fixing a grabbed node drops it from the grab; resecting grabbed tissue drops the nodes
    // that are left without elements.
    let centre = Vec3::new(0.015, SIZE, 0.015);
    let id = tissue.grab_begin(centre, 0.008).unwrap();
    let held = tissue.grab_targets(id).unwrap().len();
    let centre_node = TetMesh::block_node(CELLS, 3, 6, 3);
    tissue.fix_nodes(&[centre_node]).unwrap();
    let after_fix = tissue.grab_targets(id).unwrap();
    assert_eq!(after_fix.len(), held - 1);
    assert!(after_fix.iter().all(|(n, _)| *n != centre_node));
    tissue.resect(&Region::sphere(centre, 0.02));
    let after_resection = tissue.grab_targets(id).unwrap();
    assert!(after_resection.len() < after_fix.len());
    assert!(after_resection
        .iter()
        .all(|(n, _)| tissue.is_node_active(*n)));
    run(&mut tissue, 10);
    assert_invariants(&mesh, &tissue, "after fixing and resecting grabbed tissue");
    let _ = bottom;
}

#[test]
fn fixed_nodes_can_be_moved_and_released() {
    let (mesh, mut tissue, bottom) = clamped_block();
    let free_node = TetMesh::block_node(CELLS, 3, 3, 3);

    // Argument checks.
    assert_eq!(
        tissue.fix_nodes(&[9999]),
        Err(SimError::NodeOutOfRange(9999))
    );
    assert_eq!(
        tissue.set_fixed_position(free_node, Vec3::ZERO),
        Err(SimError::NodeNotFixed(free_node))
    );
    assert!(tissue
        .set_fixed_position(bottom[0], Vec3::new(f32::NAN, 0.0, 0.0))
        .is_err());
    assert_eq!(
        tissue.set_fixed_position(9999, Vec3::ZERO),
        Err(SimError::NodeOutOfRange(9999))
    );
    assert!(tissue.is_node_fixed(bottom[0]) && !tissue.is_node_fixed(free_node));
    assert_eq!(tissue.inverse_masses()[bottom[0] as usize], 0.0);
    assert!(tissue.inverse_masses()[free_node as usize] > 0.0);

    // Dragging the clamped face sideways drags the tissue with it.
    let shift = Vec3::new(0.004, 0.0, 0.0);
    for &node in &bottom {
        let rest = tissue.rest_positions()[node as usize];
        tissue.set_fixed_position(node, rest + shift).unwrap();
    }
    run(&mut tissue, 240);
    for &node in &bottom {
        assert_eq!(
            tissue.positions()[node as usize],
            mesh.nodes()[node as usize] + shift
        );
    }
    let follow = tissue.positions()[free_node as usize] - mesh.nodes()[free_node as usize];
    assert!(
        (follow - shift).length() < 1e-4,
        "interior node followed by {follow:?}"
    );

    // Releasing the clamp under gravity lets the whole block fall.
    tissue.release_fixed_nodes(&bottom).unwrap();
    assert!(!tissue.is_node_fixed(bottom[0]));
    tissue.set_gravity(Vec3::new(0.0, -9.81, 0.0)).unwrap();
    let y_before = tissue.positions()[bottom[0] as usize].y;
    run(&mut tissue, 30);
    assert!(tissue.positions()[bottom[0] as usize].y < y_before - 0.2);
    assert_invariants(&mesh, &tissue, "after releasing the clamp");
}

/// A step that produces a non-finite value returns `Diverged` and leaves the state from
/// before the step, bit for bit; the model keeps working once the cause is removed.
#[test]
fn divergence_is_reported_and_the_last_good_state_is_kept() {
    let (mesh, mut tissue, _) = clamped_block();
    let centre = Vec3::new(SIZE / 2.0, SIZE, SIZE / 2.0);
    let id = tissue.grab_begin(centre, 0.008).unwrap();
    tissue
        .grab_move(id, centre + Vec3::new(0.0, 0.004, 0.0))
        .unwrap();
    run(&mut tissue, 20);

    let hash = tissue.state_hash();
    let positions = bits(tissue.positions());
    let velocities = bits(tissue.velocities());
    let step_index = tissue.step_index();
    let snapshot = tissue.snapshot();

    // A finite but absurd target overflows the constraint arithmetic.
    tissue.grab_move(id, Vec3::splat(1.0e30)).unwrap();
    for _ in 0..3 {
        assert_eq!(tissue.step(), Err(SimError::Diverged { step: step_index }));
        assert_eq!(tissue.state_hash(), hash);
        assert_eq!(bits(tissue.positions()), positions);
        assert_eq!(bits(tissue.velocities()), velocities);
        assert_eq!(
            tissue.step_index(),
            step_index,
            "a failed step must not count"
        );
        assert!(tissue.positions().iter().all(|p| p.is_finite()));
    }
    assert_invariants(&mesh, &tissue, "after a diverged step");

    // Removing the cause makes the model usable again, and the run continues exactly as if
    // the failed steps had never been attempted.
    tissue
        .grab_move(id, centre + Vec3::new(0.0, 0.004, 0.0))
        .unwrap();
    let mut reference = XpbdTissue::new(&mesh, Material::default(), SimConfig::default()).unwrap();
    reference.restore(&snapshot).unwrap();
    for _ in 0..10 {
        let a = tissue.step().unwrap();
        let b = reference.step().unwrap();
        assert_eq!(a, b);
        assert_eq!(tissue.state_hash(), reference.state_hash());
    }

    // Absurd gravity is caught the same way.
    let hash = tissue.state_hash();
    tissue.set_gravity(Vec3::new(0.0, -3.0e38, 0.0)).unwrap();
    assert!(matches!(tissue.step(), Err(SimError::Diverged { .. })));
    assert_eq!(tissue.state_hash(), hash);
    tissue.set_gravity(Vec3::ZERO).unwrap();
    tissue.step().unwrap();
}

#[test]
fn configuration_is_validated() {
    let mesh = TetMesh::block([2, 2, 2], Vec3::splat(0.02), Vec3::ZERO).unwrap();
    let bad_material = Material {
        density: -1.0,
        ..Material::default()
    };
    assert!(matches!(
        XpbdTissue::new(&mesh, bad_material, SimConfig::default()),
        Err(SimError::InvalidParameter(_))
    ));
    let bad_config = SimConfig {
        dt: 0.0,
        ..SimConfig::default()
    };
    assert!(XpbdTissue::new(&mesh, Material::default(), bad_config).is_err());

    // The mesh validation is scale free, but the solver state is f32: meshes whose element
    // volumes underflow or overflow that format are rejected instead of producing NaN later.
    for scale in [1.0e-16_f32, 1.0e14] {
        let nodes = mesh.nodes().iter().map(|p| *p * (scale / 0.02)).collect();
        let odd_scale = TetMesh::new(nodes, mesh.tets().to_vec()).unwrap();
        assert!(
            matches!(
                XpbdTissue::new(&odd_scale, Material::default(), SimConfig::default()),
                Err(SimError::InvalidParameter(_))
            ),
            "a block of {scale} m must be rejected"
        );
    }

    let mut tissue = XpbdTissue::new(&mesh, Material::default(), SimConfig::default()).unwrap();
    assert!(tissue.set_substeps(0).is_err());
    assert!(tissue.set_gravity(Vec3::new(0.0, f32::NAN, 0.0)).is_err());
    // A rejected change leaves the configuration as it was.
    assert_eq!(*tissue.config(), SimConfig::default());
    tissue.set_substeps(3).unwrap();
    assert_eq!(tissue.step().unwrap().substeps, 3);
    for quality in Quality::ALL {
        tissue.set_quality(quality);
        assert_eq!(tissue.config().substeps, quality.substeps());
        assert_eq!(tissue.step().unwrap().substeps, quality.substeps());
    }
    assert_eq!(tissue.step_index(), 4);
}

/// The runtime drives the tissue through `dyn TissueModel` only.
#[test]
fn the_model_is_usable_as_a_trait_object() {
    let mesh = TetMesh::block([4, 4, 4], Vec3::splat(0.04), Vec3::ZERO).unwrap();
    let mut concrete = XpbdTissue::new(&mesh, Material::default(), SimConfig::default()).unwrap();
    concrete
        .fix_nodes(&nodes_where(&mesh, |p| p.y < 1e-6))
        .unwrap();
    let mut model: Box<dyn TissueModel> = Box::new(concrete);

    assert_eq!(model.node_count(), 125);
    assert_eq!(model.tet_count(), 384);
    assert_eq!(
        (model.live_tet_count(), model.removed_tet_count()),
        (384, 0)
    );
    model.set_quality(Quality::Low);
    let id = model
        .grab_begin(Vec3::new(0.02, 0.04, 0.02), 0.011)
        .unwrap();
    model.grab_move(id, Vec3::new(0.02, 0.045, 0.02)).unwrap();
    let stats = model.step().unwrap();
    assert_eq!((stats.step_index, stats.substeps), (0, 4));
    assert_eq!(model.step_index(), 1);
    let checkpoint = model.snapshot();
    let hash = model.state_hash();

    // (The block is already slightly deformed by the grab, so the count is not the 48 of the
    // rest configuration.)
    let report = model.resect(&Region::sphere(Vec3::new(0.02, 0.02, 0.02), 0.0105));
    assert!(report.tets_removed >= 24, "removed {}", report.tets_removed);
    assert_eq!(model.removed_tet_count(), report.tets_removed as usize);
    assert_eq!(model.removed_volume(), report.rest_volume_removed);
    assert_eq!(model.surface_version(), 1);
    assert!(model.surface_triangles().len() > 2 * 6 * 16);
    assert_ne!(model.state_hash(), hash);
    assert_eq!(model.positions().len(), 125);
    assert!(model.nearest_node(Vec3::ZERO).is_some());
    assert!(model.distance_to_surface(Vec3::ZERO).is_some());
    assert!(!model
        .ray_thickness(Vec3::new(0.011, 0.1, 0.013), -Vec3::Y)
        .is_empty());

    // Undo through the interface.
    model.restore(&checkpoint).unwrap();
    assert_eq!(model.state_hash(), hash);
    assert_eq!(model.removed_tet_count(), 0);
    assert_eq!(model.grab_count(), 1);
    assert!(model.grab_end(id));
    assert_eq!(model.release_all_grabs(), 0);
}

/// The falloff weight of a grabbed node sets the stiffness of its attachment: a node at
/// distance `d` from the centre of a grab of radius `R` has the weight `w = 1 - d / R` and is
/// held by a spring of compliance `grab_compliance / w`.
///
/// Analytic check. A single tetrahedron with both internal constraints disabled is four
/// independent point masses `m = rho V / 4`. Under gravity, a mass held by a spring of
/// compliance `alpha` (stiffness `1 / alpha`) comes to rest where the spring force balances
/// its weight, at `alpha m g` below its target. With `alpha = grab_compliance / w` the sag
/// of node `i` is therefore `grab_compliance m g / w_i`: nodes further from the grab centre
/// hang lower. That equilibrium is also the exact fixed point of the XPBD update (the
/// substep length cancels), so the tolerance only covers `f32` rounding.
#[test]
fn grab_weights_scale_the_attachment_compliance() {
    let edge = 0.02_f32;
    let nodes = vec![
        Vec3::ZERO,
        Vec3::new(edge, 0.0, 0.0),
        Vec3::new(0.0, edge, 0.0),
        Vec3::new(0.0, 0.0, edge),
    ];
    let mesh = TetMesh::new(nodes.clone(), vec![[0, 1, 2, 3]]).unwrap();
    let material = Material {
        density: 1000.0,
        distance_compliance: f32::INFINITY,
        volume_compliance: f32::INFINITY,
        damping: 40.0,
    };
    let gravity = 9.81_f32;
    let grab_compliance = 1.0_f32; // m/N
    let config = SimConfig {
        gravity: Vec3::new(0.0, -gravity, 0.0),
        grab_compliance,
        ..SimConfig::default()
    };
    let mut tissue = XpbdTissue::new(&mesh, material, config).unwrap();

    let centre = Vec3::new(0.005, 0.0, 0.0);
    let radius = 0.03_f32;
    let id = tissue.grab_begin(centre, radius).unwrap();
    let targets = tissue.grab_targets(id).unwrap();
    assert_eq!(targets.len(), 4, "the grab must hold the four nodes");
    for (node, target) in &targets {
        assert_eq!(*target, nodes[*node as usize]);
    }
    let stats = run(&mut tissue, 600);
    assert!(stats.kinetic_energy < 1e-14, "not settled: {stats:?}");

    let mass = f64::from(material.density) * mesh.total_volume() / 4.0;
    let mut sags = Vec::new();
    for (i, rest) in nodes.iter().enumerate() {
        let weight = 1.0 - f64::from((*rest - centre).length()) / f64::from(radius);
        let expected = f64::from(grab_compliance) * mass * f64::from(gravity) / weight;
        let p = tissue.positions()[i];
        let sag = f64::from(rest.y - p.y);
        println!("node {i}: weight {weight:.4}, sag {sag:.6e} m, analytic {expected:.6e} m");
        assert!(
            (sag - expected).abs() < 1e-3 * expected,
            "node {i}: sag {sag}, analytic {expected}"
        );
        assert!((p.x - rest.x).abs() < 1e-7 && (p.z - rest.z).abs() < 1e-7);
        sags.push(sag);
    }
    // Weights 0.83, 0.5, 0.31 and 0.31: the sags are clearly different and ordered.
    assert!(sags[1] > 1.5 * sags[0] && sags[2] > 1.5 * sags[1]);
    assert!((sags[2] - sags[3]).abs() < 1e-3 * sags[2]);
    // The reported grab distance is the largest of them.
    assert!((f64::from(stats.max_grab_distance) - sags[2].max(sags[3])).abs() < 1e-3 * sags[2]);
}
