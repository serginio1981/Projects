//! Hostile input: seeded random damage to bundles and random values to the scene API. Nothing
//! may panic; a bundle that still loads must satisfy every content rule.

mod common;

use common::KEY_ID;
use glam::{Quat, Vec3};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use serde_json::{json, Value};
use starkpel_core::common::{AnnotationKind, Mode};
use starkpel_scene::test_support::{write_bundle, BundleBuilder, TempDir, TestSigner};
use starkpel_scene::{
    interpolate_phase, load_bundle, CaseData, CyclePlayer, LoadPolicy, Margin, MeasureContext,
    ModelTransform, Probe, ScaleLimits, SceneState,
};

const SEED: u64 = 0x5ce_e5ce;

fn check_invariants(case: &CaseData) {
    for s in case.surfaces() {
        assert!(s.positions().iter().all(|p| p.is_finite()));
        let v = s.vertex_count() as u32;
        assert!(s.triangles().iter().flatten().all(|&i| i < v));
    }
    if let Some(sim) = case.sim_region() {
        let n = sim.nodes().len() as u32;
        assert!(sim.nodes().iter().all(|p| p.is_finite()));
        assert!(sim.tetrahedra().iter().flatten().all(|&i| i < n));
        assert!(sim.fixed_nodes().windows(2).all(|w| w[0] < w[1]));
    }
}

fn random_value(rng: &mut ChaCha8Rng) -> Value {
    match rng.gen_range(0..9) {
        0 => Value::Null,
        1 => json!(rng.gen::<bool>()),
        2 => json!(rng.gen_range(-5i64..5)),
        3 => json!(u64::MAX),
        4 => json!(rng.gen::<f64>() * 1e12),
        5 => json!("../x"),
        6 => json!([]),
        7 => json!({}),
        _ => json!("x".repeat(rng.gen_range(0..200))),
    }
}

/// Replaces a random node of the JSON tree with a random value.
fn mutate_json(v: &mut Value, rng: &mut ChaCha8Rng, depth: u32) {
    let descend = depth < 6 && rng.gen_bool(0.7);
    match v {
        Value::Object(map) if !map.is_empty() && descend => {
            let keys: Vec<String> = map.keys().cloned().collect();
            let k = &keys[rng.gen_range(0..keys.len())];
            if rng.gen_bool(0.1) {
                map.remove(k);
            } else {
                mutate_json(map.get_mut(k).unwrap(), rng, depth + 1);
            }
        }
        Value::Array(items) if !items.is_empty() && descend => {
            let i = rng.gen_range(0..items.len());
            mutate_json(&mut items[i], rng, depth + 1);
        }
        _ => *v = random_value(rng),
    }
}

#[test]
fn randomly_damaged_bundles_never_panic() {
    let mut rng = ChaCha8Rng::seed_from_u64(SEED);
    let signer = TestSigner::generate(KEY_ID);
    let ring = signer.key_ring();
    let base = BundleBuilder::phantom(KEY_ID);
    let (mut loaded, mut refused) = (0u32, 0u32);
    for round in 0..400 {
        let mut b = base.clone();
        let mut manifest = b.manifest_bytes();
        let mut resign = true;
        match round % 6 {
            0 => {
                mutate_json(&mut b.manifest, &mut rng, 0);
                manifest = b.manifest_bytes();
            }
            1 => {
                let i = rng.gen_range(0..manifest.len());
                manifest[i] = rng.gen();
            }
            2 => {
                let keys: Vec<String> = b.blobs.keys().cloned().collect();
                let k = &keys[rng.gen_range(0..keys.len())];
                let blob = b.blobs.get_mut(k).unwrap();
                if !blob.is_empty() {
                    let i = rng.gen_range(0..blob.len());
                    blob[i] = rng.gen();
                }
                if rng.gen_bool(0.5) {
                    // Also fix the descriptors so that step 9 sees the damage.
                    b.refresh_descriptors();
                    manifest = b.manifest_bytes();
                }
            }
            3 => {
                let keys: Vec<String> = b.blobs.keys().cloned().collect();
                let k = &keys[rng.gen_range(0..keys.len())];
                let blob = b.blobs.get_mut(k).unwrap();
                let len = rng.gen_range(0..blob.len() + 8);
                blob.resize(len, rng.gen());
            }
            4 => {
                let len = rng.gen_range(0..64);
                manifest = (0..len).map(|_| rng.gen()).collect();
            }
            _ => {
                resign = false;
                mutate_json(&mut b.manifest, &mut rng, 0);
                manifest = b.manifest_bytes();
            }
        }
        let signature = if resign {
            signer.sign(&manifest).to_vec()
        } else {
            signer.sign(&base.manifest_bytes()).to_vec()
        };
        let dir = TempDir::new("hostile");
        write_bundle(dir.path(), &manifest, Some(&signature), &b.blobs).unwrap();
        for policy in [LoadPolicy::signed(), LoadPolicy::allow_unsigned()] {
            match load_bundle(dir.path(), &ring, &policy) {
                Ok(case) => {
                    check_invariants(&case);
                    loaded += 1;
                }
                Err(e) => {
                    // Every error has a step and a code.
                    assert!((1..=9).contains(&e.step()));
                    let _ = e.code();
                    refused += 1;
                }
            }
        }
    }
    assert!(
        refused > 300,
        "most damage is refused ({refused} refused, {loaded} loaded)"
    );
}

#[test]
fn random_values_to_the_scene_api_never_panic() {
    let mut rng = ChaCha8Rng::seed_from_u64(SEED ^ 1);
    let specials = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.0,
        -0.0,
        f32::MAX,
        f32::MIN_POSITIVE,
        1e-30,
    ];
    let f = |rng: &mut ChaCha8Rng| -> f32 {
        if rng.gen_bool(0.3) {
            specials[rng.gen_range(0..specials.len())]
        } else {
            rng.gen_range(-10.0..10.0)
        }
    };
    let ctx = MeasureContext {
        mode: Mode::Function,
        phase: 0.0,
        topology_version: 0,
        tick: 0,
    };
    let player = CyclePlayer::new(3, 1000, 90).unwrap();
    let default = starkpel_core::common::Transform::DEFAULT_MODEL;
    let mut s = SceneState::with_parts(&default, ScaleLimits::DEFAULT, player).unwrap();
    let mut t = ModelTransform::new(&default, ScaleLimits::DEFAULT).unwrap();
    let case = common::phantom("hostile-scene").load().unwrap();
    let positions = vec![Vec3::ONE; 3 * 4];
    let mut out = vec![Vec3::ZERO; 4];
    for _ in 0..5000 {
        let v = Vec3::new(f(&mut rng), f(&mut rng), f(&mut rng));
        let w = Vec3::new(f(&mut rng), f(&mut rng), f(&mut rng));
        let q = Quat::from_xyzw(f(&mut rng), f(&mut rng), f(&mut rng), f(&mut rng));
        let x = f(&mut rng);
        let _ = t.translate(v);
        let _ = t.rotate_about(q, w);
        let _ = t.scale_about(x, w);
        let _ = t.table_to_case(v);
        let _ = s.set_clip_plane_table(v, w);
        let _ = s.add_distance(v, w, &ctx, None, None);
        let _ = s.add_volume(f64::from(x), &ctx, None, None);
        let _ = s.add_annotation(AnnotationKind::Marker, "m".into(), None, v, &[], &ctx);
        let _ = s.transform_mut().scale_about(x, v);
        let _ = s.player_mut().seek_phase(f64::from(x));
        let _ = s.player_mut().seek_fraction(f64::from(x));
        let _ = s.player_mut().set_speed(f64::from(x));
        s.player_mut().tick();
        let _ = interpolate_phase(&positions, 3, 4, f64::from(x) * 1e30, &mut out);
        for probe in [
            Probe::Point(v),
            Probe::Sphere {
                center: v,
                radius: x,
            },
            Probe::Capsule {
                a: v,
                b: w,
                radius: x,
            },
        ] {
            let _ = case.landmarks().distances(&probe);
            let _ = case.landmarks().within(&probe, Margin::Fixed(f64::from(x)));
        }
        let _ = case.landmarks().hard_limits_hit(&[v, w]);
        // The model transform always stays finite and within its limits.
        let c = t.current();
        assert!(c.translation.is_finite() && c.rotation.is_finite());
        assert!(ScaleLimits::DEFAULT.contains(c.scale));
        let p = s.player().phase();
        assert!(p.is_finite() && (0.0..3.0).contains(&p), "{p}");
        if s.measurements().len() >= 200 {
            s.reset_all();
        }
    }
    s.player_mut().set_speed(1.0).unwrap();
    s.to_pieces().expect("state stays publishable");
}
