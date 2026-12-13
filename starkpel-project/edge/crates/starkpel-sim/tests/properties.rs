//! Randomised operation sequences with fixed seeds.
//!
//! Required test covered here: (11) no panics, no NaN, surface and mass invariants intact
//! under random sequences of operations.

mod common;

use common::{assert_invariants, bits};
use glam::Vec3;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use starkpel_sim::{
    BladeSweep, GrabId, Material, Quality, Region, SimConfig, SimError, Snapshot, TetMesh,
    TissueModel, XpbdTissue,
};

const CELLS: [u32; 3] = [4, 3, 4];
const SIZE: Vec3 = Vec3::new(0.04, 0.03, 0.04);

fn point_in(rng: &mut ChaCha8Rng, lo: Vec3, hi: Vec3) -> Vec3 {
    Vec3::new(
        rng.gen_range(lo.x..hi.x),
        rng.gen_range(lo.y..hi.y),
        rng.gen_range(lo.z..hi.z),
    )
}

/// A point in a box 1 cm larger than the block on every side.
fn near_block(rng: &mut ChaCha8Rng) -> Vec3 {
    point_in(rng, Vec3::splat(-0.01), SIZE + Vec3::splat(0.01))
}

fn random_region(rng: &mut ChaCha8Rng, depth: u32) -> Region {
    match rng.gen_range(0..if depth == 0 { 3 } else { 2 }) {
        0 => Region::sphere(near_block(rng), rng.gen_range(0.002..0.012)),
        1 => Region::capsule(
            near_block(rng),
            near_block(rng),
            rng.gen_range(0.001..0.006),
        ),
        _ => {
            let parts = rng.gen_range(0..4);
            Region::union((0..parts).map(|_| random_region(rng, depth + 1)).collect())
        }
    }
}

struct Tally {
    steps: u32,
    grabs: u32,
    removals: u32,
    restores: u32,
    diverged: u32,
    overstretch: u32,
}

/// Runs `ops` random operations and checks every invariant after each one.
fn random_session(seed: u64, ops: usize) -> Tally {
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let mesh = TetMesh::block(CELLS, SIZE, Vec3::ZERO).unwrap();
    let mut tissue = XpbdTissue::new(&mesh, Material::default(), SimConfig::default()).unwrap();
    // Clamp one face so that the block cannot drift away under gravity.
    let clamp: Vec<u32> = (0..mesh.nodes().len() as u32)
        .filter(|&n| mesh.nodes()[n as usize].y < 1e-6)
        .collect();
    tissue.fix_nodes(&clamp).unwrap();
    let node_count = mesh.nodes().len() as u32;

    let mut tally = Tally {
        steps: 0,
        grabs: 0,
        removals: 0,
        restores: 0,
        diverged: 0,
        overstretch: 0,
    };
    let mut saved: Vec<Snapshot> = vec![tissue.snapshot()];
    let mut last_version = tissue.surface_version();
    let mut last_removed = tissue.removed_tet_count();

    for op in 0..ops {
        let choice = rng.gen_range(0..100);
        let context = format!("seed {seed}, op {op}, choice {choice}");
        match choice {
            0..=39 => {
                for _ in 0..rng.gen_range(1..4) {
                    let inactive: Vec<(usize, [u32; 3])> = (0..node_count)
                        .filter(|&n| !tissue.is_node_active(n) || tissue.is_node_fixed(n))
                        .map(|n| {
                            (
                                n as usize,
                                tissue.positions()[n as usize].to_array().map(f32::to_bits),
                            )
                        })
                        .collect();
                    let before = tissue.state_hash();
                    let index = tissue.step_index();
                    match tissue.step() {
                        Ok(stats) => {
                            tally.steps += 1;
                            assert_eq!(stats.step_index, index, "{context}");
                            assert_eq!(tissue.step_index(), index + 1, "{context}");
                            for value in [
                                stats.max_distance_error,
                                stats.max_volume_error,
                                stats.max_stretch,
                                stats.kinetic_energy,
                                stats.max_grab_distance,
                            ] {
                                assert!(value.is_finite() && value >= 0.0, "{context}: {stats:?}");
                            }
                            assert_eq!(
                                stats.overstretch,
                                stats.overstretched_edges > 0,
                                "{context}"
                            );
                            assert_eq!(
                                stats.overstretch,
                                stats.max_stretch > tissue.config().stretch_limit,
                                "{context}: {stats:?}"
                            );
                            tally.overstretch += u32::from(stats.overstretch);
                        }
                        Err(SimError::Diverged { step }) => {
                            tally.diverged += 1;
                            assert_eq!(step, index, "{context}");
                            assert_eq!(
                                tissue.state_hash(),
                                before,
                                "{context}: state not restored"
                            );
                            assert_eq!(tissue.step_index(), index, "{context}");
                        }
                        Err(other) => panic!("{context}: unexpected error {other}"),
                    }
                    // Kinematic and orphan nodes never move during a step.
                    for (n, position) in inactive {
                        assert_eq!(
                            tissue.positions()[n].to_array().map(f32::to_bits),
                            position,
                            "{context}: kinematic node {n} moved"
                        );
                    }
                }
            }
            40..=49 => {
                let radius = rng.gen_range(0.003..0.015);
                if let Some(id) = tissue.grab_begin(near_block(&mut rng), radius) {
                    tally.grabs += 1;
                    assert!(!tissue.grab_targets(id).unwrap().is_empty(), "{context}");
                }
            }
            50..=64 => {
                let ids = tissue.grab_ids();
                if !ids.is_empty() {
                    let id = ids[rng.gen_range(0..ids.len())];
                    // Mostly gentle moves, sometimes a violent one (5 to 30 cm away).
                    let target = if rng.gen_bool(0.85) {
                        near_block(&mut rng)
                    } else {
                        point_in(&mut rng, Vec3::splat(-0.3), Vec3::splat(0.3))
                    };
                    tissue.grab_move(id, target).unwrap();
                }
            }
            65..=71 => {
                let ids = tissue.grab_ids();
                if ids.is_empty() {
                    assert!(!tissue.grab_end(GrabId(u32::MAX)), "{context}");
                } else if rng.gen_bool(0.2) {
                    assert_eq!(tissue.release_all_grabs(), ids.len(), "{context}");
                } else {
                    assert!(
                        tissue.grab_end(ids[rng.gen_range(0..ids.len())]),
                        "{context}"
                    );
                }
            }
            72..=78 => {
                let region = random_region(&mut rng, 0);
                let report = tissue.resect(&region);
                tally.removals += u32::from(report.tets_removed > 0);
                assert_eq!(
                    report.tets_removed as usize,
                    tissue.removed_tet_count() - last_removed,
                    "{context}"
                );
            }
            79..=84 => {
                let a0 = near_block(&mut rng);
                let b0 = a0 + point_in(&mut rng, Vec3::splat(-0.02), Vec3::splat(0.02));
                let motion = point_in(&mut rng, Vec3::splat(-0.02), Vec3::splat(0.02));
                let twist = point_in(&mut rng, Vec3::splat(-0.004), Vec3::splat(0.004));
                let sweep = BladeSweep::new(a0, b0, a0 + motion, b0 + motion + twist);
                let report = tissue.incise(&sweep);
                tally.removals += u32::from(report.tets_removed > 0);
                assert_eq!(
                    report.tets_removed as usize,
                    tissue.removed_tet_count() - last_removed,
                    "{context}"
                );
            }
            85..=88 => saved.push(tissue.snapshot()),
            89..=92 => {
                let snapshot = &saved[rng.gen_range(0..saved.len())];
                tissue.restore(snapshot).unwrap();
                tally.restores += 1;
                assert_eq!(
                    bits(tissue.positions()),
                    bits(snapshot.positions()),
                    "{context}"
                );
                assert_eq!(
                    bits(tissue.velocities()),
                    bits(snapshot.velocities()),
                    "{context}"
                );
                assert_eq!(
                    tissue.removed_bitmap(),
                    snapshot.removed_bitmap(),
                    "{context}"
                );
                assert_eq!(tissue.step_index(), snapshot.step_index(), "{context}");
                assert_eq!(
                    serde_json::to_string(&tissue.snapshot()).unwrap(),
                    serde_json::to_string(snapshot).unwrap(),
                    "{context}: snapshot of the restored state differs"
                );
            }
            93..=95 => tissue.set_quality(Quality::ALL[rng.gen_range(0..3)]),
            96..=97 => {
                let gravity = point_in(&mut rng, Vec3::splat(-10.0), Vec3::splat(10.0));
                tissue.set_gravity(gravity).unwrap();
            }
            _ => {
                let nodes: Vec<u32> = (0..rng.gen_range(1..4))
                    .map(|_| rng.gen_range(0..node_count))
                    .collect();
                if rng.gen_bool(0.5) {
                    tissue.fix_nodes(&nodes).unwrap();
                } else {
                    // Never release the clamp, so the block stays in place.
                    let free: Vec<u32> = nodes.into_iter().filter(|n| !clamp.contains(n)).collect();
                    tissue.release_fixed_nodes(&free).unwrap();
                }
            }
        }

        assert_invariants(&mesh, &tissue, &context);
        // The surface version changes exactly when the removed set changes.
        let version = tissue.surface_version();
        let removed = tissue.removed_tet_count();
        if !(89..=92).contains(&choice) {
            assert!(
                removed >= last_removed,
                "{context}: elements came back without a restore"
            );
            assert_eq!(
                version != last_version,
                removed != last_removed,
                "{context}"
            );
        }
        assert!(
            version >= last_version,
            "{context}: surface version went back"
        );
        last_version = version;
        last_removed = removed;
    }
    tally
}

/// Required test 11.
#[test]
fn random_operation_sequences_keep_every_invariant() {
    let mut total = Tally {
        steps: 0,
        grabs: 0,
        removals: 0,
        restores: 0,
        diverged: 0,
        overstretch: 0,
    };
    for seed in [1u64, 2, 3, 5, 8, 13] {
        let tally = random_session(seed, 220);
        total.steps += tally.steps;
        total.grabs += tally.grabs;
        total.removals += tally.removals;
        total.restores += tally.restores;
        total.diverged += tally.diverged;
        total.overstretch += tally.overstretch;
    }
    println!(
        "random sessions: {} steps, {} grabs, {} removals, {} restores, {} over-stretched steps, {} diverged steps",
        total.steps, total.grabs, total.removals, total.restores, total.overstretch, total.diverged
    );
    // The sequences must really exercise the model.
    assert!(total.steps > 500, "only {} steps", total.steps);
    assert!(total.grabs > 20, "only {} grabs", total.grabs);
    assert!(total.removals > 20, "only {} removals", total.removals);
    assert!(total.restores > 10, "only {} restores", total.restores);
    assert!(total.overstretch > 0, "no over-stretch was ever produced");
    // Bounded inputs (targets within 30 cm, gravity within 10 m/s^2) must never diverge.
    assert_eq!(total.diverged, 0, "bounded inputs made the solver diverge");
}

/// The same seed gives the same final state: the random sessions are themselves deterministic.
#[test]
fn random_sessions_are_reproducible() {
    fn final_hash(seed: u64) -> ([u8; 32], u32) {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let mesh = TetMesh::block(CELLS, SIZE, Vec3::ZERO).unwrap();
        let mut tissue = XpbdTissue::new(&mesh, Material::default(), SimConfig::default()).unwrap();
        tissue.fix_nodes(&[0, 1, 2, 3, 4]).unwrap();
        for _ in 0..60 {
            match rng.gen_range(0..4) {
                0 => {
                    if let Some(id) = tissue.grab_begin(near_block(&mut rng), 0.01) {
                        tissue.grab_move(id, near_block(&mut rng)).unwrap();
                    }
                }
                1 => {
                    tissue.resect(&random_region(&mut rng, 0));
                }
                _ => {
                    tissue.step().unwrap();
                }
            }
        }
        (tissue.state_hash(), tissue.surface_version())
    }
    assert_eq!(final_hash(42), final_hash(42));
    assert_ne!(final_hash(42).0, final_hash(43).0);
}

/// Hostile inputs: non-finite and absurd arguments everywhere. Nothing may panic, no
/// non-finite value may enter the state, and a failed step must leave the state untouched.
#[test]
fn hostile_inputs_never_corrupt_the_state() {
    let nasty = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        1.0e30,
        -1.0e30,
        3.0e38,
        0.0,
        -0.0,
        1.0e-40,
    ];
    let mut rng = ChaCha8Rng::seed_from_u64(99);
    let mesh = TetMesh::block(CELLS, SIZE, Vec3::ZERO).unwrap();
    let mut tissue = XpbdTissue::new(&mesh, Material::default(), SimConfig::default()).unwrap();
    tissue.fix_nodes(&[0, 5, 10]).unwrap();
    let good = tissue.snapshot();

    let mut pick = |rng: &mut ChaCha8Rng| -> f32 {
        if rng.gen_bool(0.5) {
            nasty[rng.gen_range(0..nasty.len())]
        } else {
            rng.gen_range(-0.05..0.09)
        }
    };
    let mut diverged = 0;
    let mut rejected = 0;
    for op in 0..600 {
        let context = format!("hostile op {op}");
        let v = |rng: &mut ChaCha8Rng, pick: &mut dyn FnMut(&mut ChaCha8Rng) -> f32| {
            Vec3::new(pick(rng), pick(rng), pick(rng))
        };
        match rng.gen_range(0..10) {
            0 => {
                let (centre, radius) = (v(&mut rng, &mut pick), pick(&mut rng));
                tissue.grab_begin(centre, radius);
            }
            1 => {
                let target = v(&mut rng, &mut pick);
                let id = tissue.grab_ids().first().copied().unwrap_or(GrabId(3));
                rejected += u32::from(tissue.grab_move(id, target).is_err());
            }
            2 => {
                let region = match rng.gen_range(0..3) {
                    0 => Region::sphere(v(&mut rng, &mut pick), pick(&mut rng)),
                    1 => Region::capsule(
                        v(&mut rng, &mut pick),
                        v(&mut rng, &mut pick),
                        pick(&mut rng),
                    ),
                    _ => Region::union(vec![
                        Region::sphere(v(&mut rng, &mut pick), pick(&mut rng)),
                        Region::union(vec![]),
                    ]),
                };
                tissue.resect(&region);
            }
            3 => {
                let sweep = BladeSweep::new(
                    v(&mut rng, &mut pick),
                    v(&mut rng, &mut pick),
                    v(&mut rng, &mut pick),
                    v(&mut rng, &mut pick),
                );
                tissue.incise(&sweep);
            }
            4 => {
                let gravity = v(&mut rng, &mut pick);
                rejected += u32::from(tissue.set_gravity(gravity).is_err());
            }
            5 => {
                let _ = tissue.ray_thickness(v(&mut rng, &mut pick), v(&mut rng, &mut pick));
                let _ = tissue.nearest_node(v(&mut rng, &mut pick));
                let _ = tissue.distance_to_surface(v(&mut rng, &mut pick));
            }
            6 => {
                let node = rng.gen_range(0..200u32);
                let position = v(&mut rng, &mut pick);
                rejected += u32::from(tissue.set_fixed_position(node, position).is_err());
                rejected += u32::from(tissue.fix_nodes(&[node]).is_err());
            }
            7 => {
                // Occasionally start again from a sane state so that the run keeps moving.
                if rng.gen_bool(0.3) {
                    tissue.restore(&good).unwrap();
                    tissue.set_gravity(Vec3::ZERO).unwrap();
                    tissue.release_all_grabs();
                }
            }
            _ => {
                let before = tissue.state_hash();
                let index = tissue.step_index();
                match tissue.step() {
                    Ok(_) => assert_eq!(tissue.step_index(), index + 1, "{context}"),
                    Err(SimError::Diverged { .. }) => {
                        diverged += 1;
                        assert_eq!(tissue.state_hash(), before, "{context}: state not restored");
                        assert_eq!(tissue.step_index(), index, "{context}");
                    }
                    Err(other) => panic!("{context}: unexpected error {other}"),
                }
            }
        }
        assert!(
            tissue.positions().iter().all(|p| p.is_finite()),
            "{context}: non-finite position"
        );
        assert!(
            tissue.velocities().iter().all(|p| p.is_finite()),
            "{context}: non-finite velocity"
        );
        for id in tissue.grab_ids() {
            for (_, target) in tissue.grab_targets(id).unwrap() {
                assert!(target.is_finite(), "{context}: non-finite grab target");
            }
        }
    }
    println!("hostile inputs: {diverged} diverged steps, {rejected} rejected calls");
    // The run must have hit both defences: rejected arguments and diverged steps.
    assert!(rejected > 50, "only {rejected} calls were rejected");
    assert!(
        diverged > 0,
        "no step diverged: the hostile inputs were too tame"
    );
}
