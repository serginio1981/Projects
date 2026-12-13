//! Determinism, state hashing and snapshots.
//!
//! Required tests covered here: (4) two runs with the same inputs give the same state hash at
//! every step, in the same process and in separate processes, (5) snapshot / restore are
//! bit-exact.

mod common;

use common::{assert_invariants, bits, hex, nodes_where};
use glam::Vec3;
use sha2::{Digest, Sha256};
use starkpel_sim::{
    state_hash_of, BladeSweep, Material, Quality, Region, SimConfig, SimError, Snapshot, TetMesh,
    TissueModel, XpbdTissue,
};

const CELLS: [u32; 3] = [5, 4, 4];
const SIZE: Vec3 = Vec3::new(0.05, 0.04, 0.04);

fn new_tissue() -> (TetMesh, XpbdTissue) {
    let mesh = TetMesh::block(CELLS, SIZE, Vec3::ZERO).unwrap();
    let config = SimConfig {
        gravity: Vec3::new(0.0, -2.0, 0.0),
        ..SimConfig::default()
    };
    let mut tissue = XpbdTissue::new(&mesh, Material::default(), config).unwrap();
    tissue
        .fix_nodes(&nodes_where(&mesh, |p| p.x < 1e-6))
        .unwrap();
    (mesh, tissue)
}

/// A scripted session touching every state-changing call: steps, two grabs, quality changes,
/// a resection, an incision, a kinematic node move. `variant` perturbs one input slightly.
/// Returns the state hash after every step.
fn scripted_session(
    tissue: &mut XpbdTissue,
    first_step: usize,
    steps: usize,
    variant: bool,
) -> Vec<[u8; 32]> {
    let mut hashes = Vec::with_capacity(steps);
    let mut grab_a = tissue.grab_ids().first().copied();
    let mut grab_b = tissue.grab_ids().get(1).copied();
    for step in first_step..first_step + steps {
        match step {
            5 => {
                grab_a = tissue.grab_begin(Vec3::new(0.05, 0.04, 0.02), 0.012);
                assert!(grab_a.is_some());
            }
            20 => {
                grab_b = tissue.grab_begin(Vec3::new(0.03, 0.0, 0.02), 0.011);
                assert!(grab_b.is_some());
            }
            40 => tissue.set_quality(Quality::High),
            55 => {
                let report = tissue.resect(&Region::union(vec![
                    Region::sphere(Vec3::new(0.025, 0.03, 0.02), 0.009),
                    Region::capsule(
                        Vec3::new(0.04, 0.0, 0.0),
                        Vec3::new(0.04, 0.01, 0.04),
                        0.006,
                    ),
                ]));
                assert!(report.tets_removed > 0);
            }
            70 => {
                let report = tissue.incise(&BladeSweep::new(
                    Vec3::new(0.0175, 0.022, -0.01),
                    Vec3::new(0.0175, 0.022, 0.05),
                    Vec3::new(0.0175, 0.06, -0.01),
                    Vec3::new(0.0175, 0.06, 0.05),
                ));
                assert!(report.tets_removed > 0);
            }
            85 => {
                tissue.set_quality(Quality::Low);
                tissue.grab_end(grab_b.expect("grab b is active"));
            }
            95 => {
                let node = TetMesh::block_node(CELLS, 0, 2, 2);
                let rest = tissue.rest_positions()[node as usize];
                tissue
                    .set_fixed_position(node, rest + Vec3::new(-0.002, 0.0, 0.001))
                    .unwrap();
            }
            _ => {}
        }
        if step >= 5 {
            if let Some(id) = grab_a {
                let t = step as f32 * 0.05;
                let wobble = if variant && step == 30 { 1.0e-6 } else { 0.0 };
                let target = Vec3::new(
                    0.05 + 0.006 * t.sin() + wobble,
                    0.04 + 0.004 * t.cos(),
                    0.02,
                );
                tissue.grab_move(id, target).unwrap();
            }
        }
        if (20..85).contains(&step) {
            if let Some(id) = grab_b {
                tissue
                    .grab_move(id, Vec3::new(0.03, -0.0001 * (step - 20) as f32, 0.02))
                    .unwrap();
            }
        }
        tissue
            .step()
            .expect("the scripted session must not diverge");
        hashes.push(tissue.state_hash());
    }
    hashes
}

/// Required test 4: same inputs, same hash at every step.
#[test]
fn two_runs_with_the_same_inputs_produce_the_same_hashes() {
    let (mesh, mut first) = new_tissue();
    let (_, mut second) = new_tissue();
    let a = scripted_session(&mut first, 0, 120, false);
    let b = scripted_session(&mut second, 0, 120, false);
    assert_eq!(a.len(), 120);
    for (step, (x, y)) in a.iter().zip(&b).enumerate() {
        assert_eq!(hex(x), hex(y), "hashes differ at step {step}");
    }
    assert_eq!(bits(first.positions()), bits(second.positions()));
    assert_eq!(bits(first.velocities()), bits(second.velocities()));
    assert_eq!(first.surface_triangles(), second.surface_triangles());
    assert_eq!(first.surface_version(), second.surface_version());
    assert_eq!(
        first.removed_volume().to_bits(),
        second.removed_volume().to_bits()
    );
    assert_invariants(&mesh, &first, "end of the scripted session");

    // The session really exercised the model: the state changes at every step, elements were
    // removed and the tissue is deformed.
    for pair in a.windows(2) {
        assert_ne!(
            pair[0], pair[1],
            "two consecutive steps left the state untouched"
        );
    }
    assert!(first.removed_tet_count() > 20);
    assert_eq!(first.surface_version(), 2);

    // The hash is sensitive: a 1 micrometre change in one grab target at step 30 changes every
    // hash from that step on, and none before.
    let (_, mut third) = new_tissue();
    let c = scripted_session(&mut third, 0, 120, true);
    assert_eq!(a[..30], c[..30]);
    for step in 30..120 {
        assert_ne!(
            hex(&a[step]),
            hex(&c[step]),
            "perturbation not visible at step {step}"
        );
    }
}

/// The hash is the SHA-256 of the positions (f32 little-endian) followed by the removed
/// bitmap, LSB first, recomputed here without using the crate helpers.
#[test]
fn state_hash_matches_an_independent_computation() {
    let (_, mut tissue) = new_tissue();
    scripted_session(&mut tissue, 0, 60, false);
    assert!(tissue.removed_tet_count() > 0);

    let mut preimage = Vec::new();
    for p in tissue.positions() {
        for c in [p.x, p.y, p.z] {
            preimage.extend_from_slice(&c.to_bits().to_le_bytes());
        }
    }
    assert_eq!(preimage.len(), tissue.node_count() * 12);
    let mut bitmap = vec![0u8; tissue.tet_count().div_ceil(8)];
    for t in 0..tissue.tet_count() {
        if tissue.is_tet_removed(t) {
            bitmap[t / 8] |= 1 << (t % 8);
        }
    }
    assert_eq!(bitmap, tissue.removed_bitmap());
    preimage.extend_from_slice(&bitmap);
    let expected: [u8; 32] = Sha256::digest(&preimage).into();
    assert_eq!(hex(&tissue.state_hash()), hex(&expected));

    // Removing one more element changes the hash through the bitmap alone.
    let positions = bits(tissue.positions());
    let before = tissue.state_hash();
    assert!(
        tissue
            .resect(&Region::sphere(Vec3::new(0.045, 0.035, 0.035), 0.004))
            .tets_removed
            > 0
    );
    assert_eq!(bits(tissue.positions()), positions);
    assert_ne!(tissue.state_hash(), before);
}

/// The hash agrees with the shared test vectors of the contracts folder.
#[test]
fn state_hash_matches_the_contract_vectors() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../contracts/vectors/state-hash.json"
    );
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("contract vectors not found at {path}: {e}"));
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    let vectors = doc["vectors"]
        .as_array()
        .expect("'vectors' must be an array");
    assert!(
        vectors.len() >= 4,
        "expected several vectors, found {}",
        vectors.len()
    );

    let mut with_removed = 0;
    for vector in vectors {
        let name = vector["name"].as_str().unwrap();
        let positions: Vec<Vec3> = vector["positions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                let c: Vec<f32> = p
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_f64().unwrap() as f32)
                    .collect();
                assert_eq!(c.len(), 3, "{name}: a position needs three coordinates");
                Vec3::new(c[0], c[1], c[2])
            })
            .collect();
        assert_eq!(
            positions.len() as u64,
            vector["particle_count"].as_u64().unwrap(),
            "{name}"
        );
        let tet_count = vector["tet_count"].as_u64().unwrap() as usize;
        let mut removed = vec![false; tet_count];
        for t in vector["removed_tets"].as_array().unwrap() {
            removed[t.as_u64().unwrap() as usize] = true;
        }
        with_removed += usize::from(removed.iter().any(|r| *r));
        let expected = vector["sha256"].as_str().unwrap();
        assert_eq!(
            hex(&state_hash_of(&positions, &removed)),
            expected,
            "vector '{name}'"
        );
    }
    assert!(
        with_removed >= 2,
        "the vectors must exercise the removed bitmap"
    );

    // The vector with a single intact tetrahedron is also a valid mesh: the model built from
    // it must hash to the same value.
    let single = vectors
        .iter()
        .find(|v| v["name"] == "one_tetrahedron_intact")
        .expect("vector 'one_tetrahedron_intact' is missing");
    let nodes: Vec<Vec3> = single["positions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let c: Vec<f32> = p
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap() as f32)
                .collect();
            Vec3::new(c[0], c[1], c[2])
        })
        .collect();
    let mesh = TetMesh::new(nodes, vec![[0, 1, 2, 3]]).unwrap();
    let tissue = XpbdTissue::new(&mesh, Material::default(), SimConfig::default()).unwrap();
    assert_eq!(
        hex(&tissue.state_hash()),
        single["sha256"].as_str().unwrap()
    );
}

/// The hash covers raw bit patterns: +0.0 and -0.0 differ, and so does the node order.
#[test]
fn state_hash_is_over_bit_patterns() {
    let a = [Vec3::new(0.0, 1.0, 2.0), Vec3::new(3.0, 4.0, 5.0)];
    let b = [Vec3::new(-0.0, 1.0, 2.0), Vec3::new(3.0, 4.0, 5.0)];
    let c = [a[1], a[0]];
    let none = [false; 3];
    assert_ne!(state_hash_of(&a, &none), state_hash_of(&b, &none));
    assert_ne!(state_hash_of(&a, &none), state_hash_of(&c, &none));
    assert_ne!(
        state_hash_of(&a, &none),
        state_hash_of(&a, &[false, true, false])
    );
    // The bitmap length is part of the preimage: 8 and 9 intact tetrahedra differ.
    assert_ne!(
        state_hash_of(&a, &[false; 8]),
        state_hash_of(&a, &[false; 9])
    );
    assert_eq!(
        hex(&state_hash_of(&[], &[])),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        "SHA-256 of the empty string"
    );
}

/// Bit patterns of everything a snapshot exposes: positions, velocities, removed bitmap, step.
type SnapshotBits = (Vec<[u32; 3]>, Vec<[u32; 3]>, Vec<u8>, u64);

fn snapshot_bits(s: &Snapshot) -> SnapshotBits {
    (
        bits(s.positions()),
        bits(s.velocities()),
        s.removed_bitmap().to_vec(),
        s.step_index(),
    )
}

/// Required test 5: snapshot / restore are exact, bit for bit.
#[test]
fn snapshot_and_restore_are_bit_exact() {
    let (mesh, mut tissue) = new_tissue();
    // Take the snapshot in the middle of the session: two active grabs, High quality about to
    // be selected, non-zero velocities.
    let before = scripted_session(&mut tissue, 0, 30, false);
    let snapshot = tissue.snapshot();
    let hash_at_snapshot = tissue.state_hash();
    assert_eq!(hash_at_snapshot, before[29]);
    assert_eq!(snapshot.step_index(), 30);
    assert_eq!(tissue.grab_count(), 2);
    assert!(
        tissue.velocities().iter().any(|v| v.length() > 1e-4),
        "the state must be moving"
    );

    // Taking a snapshot does not disturb the run.
    let (_, mut undisturbed) = new_tissue();
    let reference = scripted_session(&mut undisturbed, 0, 120, false);
    let continued = scripted_session(&mut tissue, 30, 90, false);
    assert_eq!(continued, reference[30..]);
    let end_positions = bits(tissue.positions());
    assert!(
        tissue.removed_tet_count() > 0,
        "the continuation removed elements"
    );
    assert_eq!(tissue.surface_version(), 2);

    // Restore: positions, velocities, removed set, grabs and step counter come back exactly.
    tissue.restore(&snapshot).unwrap();
    assert_eq!(tissue.state_hash(), hash_at_snapshot);
    assert_eq!(tissue.step_index(), 30);
    assert_eq!(tissue.removed_tet_count(), 0);
    assert_eq!(tissue.removed_volume(), 0.0);
    assert_eq!(tissue.grab_count(), 2);
    assert_eq!(snapshot_bits(&tissue.snapshot()), snapshot_bits(&snapshot));
    assert_eq!(
        serde_json::to_string(&tissue.snapshot()).unwrap(),
        serde_json::to_string(&snapshot).unwrap(),
        "a snapshot of the restored state must equal the original, grabs included"
    );
    // The surface is the intact one again, and its version went up (it never goes back).
    assert_eq!(
        tissue.surface_triangles().len(),
        2 * 2 * (5 * 4 + 4 * 4 + 5 * 4)
    );
    assert_eq!(tissue.surface_version(), 3);
    assert_invariants(&mesh, &tissue, "after restore");

    // Replaying the same inputs after the undo reproduces the same trajectory. The quality is
    // configuration, not state: the script left it at Low, so it is set back by hand.
    tissue.set_quality(Quality::Medium);
    let replayed = scripted_session(&mut tissue, 30, 90, false);
    assert_eq!(replayed, reference[30..]);
    assert_eq!(bits(tissue.positions()), end_positions);

    // A snapshot can be restored into a fresh model built from the same mesh.
    let (_, mut fresh) = new_tissue();
    fresh.restore(&snapshot).unwrap();
    assert_eq!(scripted_session(&mut fresh, 30, 90, false), reference[30..]);
}

#[test]
fn snapshot_survives_serialisation_and_rejects_foreign_data() {
    let (_, mut tissue) = new_tissue();
    scripted_session(&mut tissue, 0, 75, false);
    let snapshot = tissue.snapshot();
    assert!(snapshot.removed_bitmap().iter().any(|b| *b != 0));

    // JSON round trip keeps every bit (finite f32 values print in shortest round-trip form).
    let json = serde_json::to_string(&snapshot).unwrap();
    let back: Snapshot = serde_json::from_str(&json).unwrap();
    assert_eq!(snapshot_bits(&back), snapshot_bits(&snapshot));
    let (_, mut other) = new_tissue();
    other.restore(&back).unwrap();
    assert_eq!(other.state_hash(), tissue.state_hash());
    assert_eq!(other.surface_triangles(), tissue.surface_triangles());
    assert_eq!(
        other.removed_volume().to_bits(),
        tissue.removed_volume().to_bits()
    );
    assert_eq!(other.grab_ids(), tissue.grab_ids());
    // Both continue identically once the configuration matches (the quality is not part of
    // the snapshot; the script had raised it to High at step 40).
    other.set_quality(Quality::High);
    for _ in 0..10 {
        tissue.step().unwrap();
        other.step().unwrap();
        assert_eq!(tissue.state_hash(), other.state_hash());
    }

    // A snapshot of a different mesh is rejected and leaves the model untouched.
    let small = TetMesh::block([2, 2, 2], Vec3::splat(0.02), Vec3::ZERO).unwrap();
    let foreign = XpbdTissue::new(&small, Material::default(), SimConfig::default())
        .unwrap()
        .snapshot();
    let hash = other.state_hash();
    assert!(matches!(
        other.restore(&foreign),
        Err(SimError::SnapshotMismatch(_))
    ));
    assert_eq!(other.state_hash(), hash);

    // Corrupted contents are rejected too: a NaN position, a bitmap with a padding bit set,
    // a grab that names a node outside the mesh.
    let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
    value["positions"][3][1] = serde_json::json!(null);
    assert!(
        serde_json::from_value::<Snapshot>(value).is_err(),
        "null is not a coordinate"
    );

    let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
    let last = value["removed_bitmap"].as_array().unwrap().len() - 1;
    // 5 * 4 * 4 * 6 = 480 tetrahedra fill 60 bytes exactly, so shorten the bitmap instead.
    value["removed_bitmap"].as_array_mut().unwrap().remove(last);
    let truncated: Snapshot = serde_json::from_value(value).unwrap();
    assert!(matches!(
        other.restore(&truncated),
        Err(SimError::SnapshotMismatch(_))
    ));

    let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
    value["fixed_bitmap"][18] = serde_json::json!(255);
    let padded: Snapshot = serde_json::from_value(value).unwrap();
    assert!(matches!(
        other.restore(&padded),
        Err(SimError::SnapshotMismatch(_))
    ));

    let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
    value["grabs"][0]["nodes"][0]["node"] = serde_json::json!(100_000);
    let bad_grab: Snapshot = serde_json::from_value(value).unwrap();
    assert!(matches!(
        other.restore(&bad_grab),
        Err(SimError::SnapshotMismatch(_))
    ));

    let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
    value["velocities"][0][0] = serde_json::json!(1.0e300);
    // 1e300 does not fit an f32: serde rejects it or it becomes infinite, and an infinite
    // velocity must not be restored.
    if let Ok(overflow) = serde_json::from_value::<Snapshot>(value) {
        assert!(matches!(
            other.restore(&overflow),
            Err(SimError::SnapshotMismatch(_))
        ));
    }
    assert_eq!(
        other.state_hash(),
        hash,
        "rejected snapshots must not modify the model"
    );
}

/// Equal node and tetrahedron counts do not make two meshes the same: a 4x3x4 block and a
/// 3x4x4 block both have 100 nodes and 288 tetrahedra. Restoring the state of one on the
/// other would put every node at a position that has nothing to do with its rest lengths, so
/// the snapshot carries the fingerprint of its mesh and `restore` refuses a foreign one.
#[test]
fn restore_rejects_a_snapshot_of_another_mesh_with_the_same_counts() {
    let mesh_a = TetMesh::block([4, 3, 4], Vec3::new(0.04, 0.03, 0.04), Vec3::ZERO).unwrap();
    let mesh_b = TetMesh::block([3, 4, 4], Vec3::new(0.03, 0.04, 0.04), Vec3::ZERO).unwrap();
    assert_eq!(mesh_a.nodes().len(), mesh_b.nodes().len());
    assert_eq!(mesh_a.tets().len(), mesh_b.tets().len());
    assert_ne!(mesh_a.fingerprint(), mesh_b.fingerprint());

    let mut a = XpbdTissue::new(&mesh_a, Material::default(), SimConfig::default()).unwrap();
    let mut b = XpbdTissue::new(&mesh_b, Material::default(), SimConfig::default()).unwrap();
    assert_eq!(a.mesh_fingerprint(), mesh_a.fingerprint());
    a.grab_begin(Vec3::new(0.02, 0.03, 0.02), 0.012).unwrap();
    for _ in 0..5 {
        a.step().unwrap();
    }
    let foreign = a.snapshot();
    assert_eq!(foreign.mesh_fingerprint, mesh_a.fingerprint());

    let before = (b.state_hash(), b.step_index(), b.grab_count());
    assert_eq!(
        b.restore(&foreign),
        Err(SimError::SnapshotMismatch("mesh fingerprint differs"))
    );
    assert_eq!((b.state_hash(), b.step_index(), b.grab_count()), before);
    let stats = b.step().unwrap();
    assert_eq!(
        (stats.max_stretch, stats.kinetic_energy),
        (1.0, 0.0),
        "the rejected snapshot must not have deformed the block"
    );

    // The same data with one bit of the fingerprint changed is rejected by its own mesh, and
    // accepted again once the fingerprint is put back.
    let mut tampered = foreign.clone();
    tampered.mesh_fingerprint[7] ^= 0x10;
    let hash = a.state_hash();
    assert!(matches!(
        a.restore(&tampered),
        Err(SimError::SnapshotMismatch(_))
    ));
    assert_eq!(a.state_hash(), hash);
    tampered.mesh_fingerprint[7] ^= 0x10;
    a.restore(&tampered).unwrap();
    assert_eq!(a.state_hash(), hash);

    // A model built from an equal mesh accepts it.
    let twin_mesh = TetMesh::block([4, 3, 4], Vec3::new(0.04, 0.03, 0.04), Vec3::ZERO).unwrap();
    let mut twin = XpbdTissue::new(&twin_mesh, Material::default(), SimConfig::default()).unwrap();
    twin.restore(&foreign).unwrap();
    assert_eq!(twin.state_hash(), hash);
}

/// Grab handles in a snapshot must be unique, in creation order and below the id counter;
/// otherwise two grabs could answer to the same handle after a restore.
#[test]
fn restore_rejects_inconsistent_grab_handles() {
    let (_, mut tissue) = new_tissue();
    let first = tissue
        .grab_begin(Vec3::new(0.05, 0.04, 0.02), 0.012)
        .unwrap();
    let second = tissue
        .grab_begin(Vec3::new(0.03, 0.0, 0.02), 0.011)
        .unwrap();
    assert!(first.0 < second.0);
    tissue.step().unwrap();
    let good = tissue.snapshot();
    assert_eq!(good.grabs.len(), 2);
    let hash = tissue.state_hash();

    let mut duplicate = good.clone();
    duplicate.grabs[1].id = duplicate.grabs[0].id;
    let mut reordered = good.clone();
    reordered.grabs.swap(0, 1);
    let mut beyond_counter = good.clone();
    beyond_counter.next_grab_id = second.0;
    let mut zero_weight = good.clone();
    zero_weight.grabs[0].nodes[0].weight = 0.0;
    let mut bad_target = good.clone();
    bad_target.grabs[1].target.y = f32::NAN;
    for (label, snapshot) in [
        ("duplicate id", &duplicate),
        ("ids out of order", &reordered),
        ("id not below the counter", &beyond_counter),
        ("zero weight", &zero_weight),
        ("non-finite target", &bad_target),
    ] {
        assert_eq!(
            tissue.restore(snapshot),
            Err(SimError::SnapshotMismatch("grab data is malformed")),
            "{label}"
        );
        assert_eq!(tissue.state_hash(), hash, "{label}");
        assert_eq!(tissue.grab_ids(), vec![first, second], "{label}");
    }
    tissue.restore(&good).unwrap();
    assert_eq!(tissue.grab_ids(), vec![first, second]);
}

/// SHA-256 over the state hashes of a full scripted session.
fn session_digest() -> String {
    let (_, mut tissue) = new_tissue();
    let mut chain = Sha256::new();
    for hash in scripted_session(&mut tissue, 0, 90, false) {
        chain.update(hash);
    }
    hex(&chain.finalize())
}

const CHILD_MARKER: &str = "STARKPEL_SIM_SESSION_DIGEST_CHILD";

/// Required test 4, across processes: the same session run in two fresh processes of this
/// test binary gives the same hashes as in this process. This is what catches an order that
/// depends on addresses, on per-process hash seeds or on anything else that two runs inside
/// one process would share.
///
/// The child is this same test, started with an environment variable that makes it print the
/// digest instead of spawning again.
#[test]
fn hashes_are_identical_across_processes() {
    let digest = session_digest();
    if std::env::var_os(CHILD_MARKER).is_some() {
        println!("session-digest={digest}");
        return;
    }
    let exe = std::env::current_exe().expect("path of the test binary");
    for run in 0..2 {
        let output = std::process::Command::new(&exe)
            .args([
                "hashes_are_identical_across_processes",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_MARKER, "1")
            .output()
            .expect("the test binary can be started again");
        assert!(
            output.status.success(),
            "child run {run} failed: {output:?}"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        // The harness prints its own "test ... " prefix on the same line.
        let child: String = stdout
            .split_once("session-digest=")
            .map(|(_, rest)| rest.chars().take_while(char::is_ascii_hexdigit).collect())
            .unwrap_or_else(|| panic!("child run {run} printed no digest: {stdout}"));
        assert_eq!(child.len(), 64, "child run {run}: {stdout}");
        assert_eq!(child, digest, "child run {run} diverged from this process");
    }
}
