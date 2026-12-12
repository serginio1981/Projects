//! Loading of well-formed bundles (`specs/case-bundle.md`) and of the contract examples.

mod common;

use common::{close, manifest_validator, phantom, read_contract, write_signed, KEY_ID};
use glam::Vec3;
use serde_json::{json, Value};
use starkpel_core::crypto::{sha256_hex, Sha256Hex};
use starkpel_core::mqtt::CaseSyncError;
use starkpel_core::Validate;
use starkpel_scene::test_support::{
    phantom_endo_vertex, write_bundle, BundleBuilder, TempDir, TestSigner, PHANTOM_PHASES,
};
use starkpel_scene::{load_bundle, BundleError, LoadPolicy, SignatureStatus};

#[test]
fn writer_manifests_conform_to_the_schema() {
    let validator = manifest_validator();
    for builder in [
        BundleBuilder::phantom(KEY_ID),
        BundleBuilder::view_only_study(KEY_ID),
    ] {
        let errors: Vec<String> = validator
            .iter_errors(&builder.manifest)
            .map(|e| format!("{e} at {}", e.instance_path))
            .collect();
        assert!(errors.is_empty(), "{errors:#?}");
    }
}

#[test]
fn phantom_with_every_blob_shape_loads() {
    let w = phantom("load-phantom");
    let case = w.load().expect("phantom loads");

    let manifest_bytes = std::fs::read(w.path().join("manifest.json")).unwrap();
    assert_eq!(case.manifest_bytes(), &manifest_bytes[..]);
    assert_eq!(case.manifest_sha256().to_hex(), sha256_hex(&manifest_bytes));
    assert!(case.signature_verified());
    assert!(
        matches!(case.signature(), SignatureStatus::Verified { key_id } if key_id.as_str() == KEY_ID)
    );
    assert_eq!(case.phase_count(), PHANTOM_PHASES as u16);

    // [P, V, 3] positions and [T, 3] indices.
    assert_eq!(case.surfaces().len(), 2);
    let endo = case.surface("endo").expect("endo surface");
    assert_eq!(endo.phase_count(), 3);
    assert_eq!(endo.vertex_count(), 8);
    assert_eq!(endo.triangles().len(), 12);
    for phase in 0..PHANTOM_PHASES {
        let got = endo.phase_positions(phase as usize).unwrap();
        for (i, p) in got.iter().enumerate() {
            assert_eq!(p.to_array(), phantom_endo_vertex(i as u32, phase));
        }
    }
    let wall = case.surface("wall_outer").expect("wall surface");
    assert_eq!((wall.vertex_count(), wall.triangles().len()), (4, 4));

    // [N, 3] nodes, [M, 4] tetrahedra, [F] fixed nodes.
    let sim = case.sim_region().expect("simulation region");
    assert_eq!(sim.nodes().len(), 8);
    assert_eq!(sim.tetrahedra().len(), 6);
    assert_eq!(sim.fixed_nodes(), &[0, 1, 2, 3]);
    assert_eq!(sim.rest_phase_index(), 0);
    assert!(close(sim.rest_volume_m3(), 0.02f64.powi(3), 1e-12));

    assert_eq!(case.landmarks().len(), 3);
    let summary = case.case_summary();
    summary.validate().expect("case summary conforms");
    assert!(summary.has_sim_region);
    assert_eq!(summary.rest_phase_index, Some(0));
    assert!(summary.signature_verified);
    let t = case.default_model_transform();
    assert_eq!(t.translation, [0.0, 0.15, 0.0]);
}

#[test]
fn view_only_study_with_attestation_loads() {
    let w = write_signed(
        &BundleBuilder::view_only_study(KEY_ID),
        TestSigner::generate(KEY_ID),
        "load-study",
    );
    let case = w.load().expect("study loads");
    assert!(case.sim_region().is_none());
    assert_eq!(case.phase_count(), 1);
    assert!(case.landmarks().is_empty());
    let summary = case.case_summary();
    assert!(!summary.has_sim_region);
    assert_eq!(summary.rest_phase_index, None);
    summary.validate().unwrap();
}

#[test]
fn empty_fixed_node_list_is_a_zero_byte_blob() {
    let mut b = BundleBuilder::phantom(KEY_ID);
    b.set_blob_u32("sim_fixed", &[0], &[]);
    let w = write_signed(&b, TestSigner::generate(KEY_ID), "load-nofixed");
    assert_eq!(
        std::fs::metadata(w.path().join("blobs/sim_fixed.bin"))
            .unwrap()
            .len(),
        0
    );
    let case = w.load().expect("loads");
    assert!(case.sim_region().unwrap().fixed_nodes().is_empty());
}

#[test]
fn allow_unsigned_loads_and_marks_the_case() {
    let b = BundleBuilder::phantom(KEY_ID);
    // Without manifest.sig and with a key no ring knows.
    let dir = TempDir::new("load-unsigned");
    b.write(dir.path(), None).unwrap();
    let empty = starkpel_core::crypto::KeyRing::new();
    let err = load_bundle(dir.path(), &empty, &LoadPolicy::signed()).unwrap_err();
    assert!(matches!(err, BundleError::UnknownKey(_)), "{err:?}");
    let case = load_bundle(dir.path(), &empty, &LoadPolicy::allow_unsigned()).expect("dev load");
    assert!(!case.signature_verified());
    assert_eq!(case.signature(), &SignatureStatus::NotVerified);
    assert!(!case.case_summary().signature_verified);

    // A signature that does not verify is not looked at either; the flag says so.
    let w = phantom("load-unsigned-bad");
    std::fs::write(w.path().join("manifest.sig"), [7u8; 64]).unwrap();
    let case = load_bundle(w.path(), &w.ring, &LoadPolicy::allow_unsigned()).unwrap();
    assert!(!case.signature_verified());
}

#[test]
fn expected_manifest_hash_is_step_five() {
    let w = phantom("load-expect");
    let good = Sha256Hex::parse(&sha256_hex(
        &std::fs::read(w.path().join("manifest.json")).unwrap(),
    ))
    .unwrap();
    load_bundle(w.path(), &w.ring, &LoadPolicy::signed().expecting(good)).expect("matches");
    let err = load_bundle(
        w.path(),
        &w.ring,
        &LoadPolicy::signed().expecting(Sha256Hex::ZERO),
    )
    .unwrap_err();
    assert!(
        matches!(err, BundleError::ManifestHashMismatch { .. }),
        "{err:?}"
    );
    assert_eq!(err.step(), 5);
    assert_eq!(err.code(), CaseSyncError::HashMismatch);
}

#[test]
fn surface_at_interpolates_between_recorded_phases() {
    let case = phantom("load-surface").load().unwrap();
    let endo = case.surface("endo").unwrap();
    let mut out = vec![Vec3::ZERO; endo.vertex_count()];
    endo.surface_at(0.5, &mut out).unwrap();
    let a = Vec3::from_array(phantom_endo_vertex(7, 0));
    let b = Vec3::from_array(phantom_endo_vertex(7, 1));
    assert!((out[7] - (a + b) * 0.5).length() < 1e-7);
}

/// The invalid contract examples, signed with a test key, are refused with the code the
/// contract expects; the valid ones pass steps 1 to 7 and stop at step 8 because the
/// examples come without blobs.
#[test]
fn contract_examples_are_judged_as_the_contract_says() {
    let signer = TestSigner::generate("test-vector-key-not-for-production");
    let ring = signer.key_ring();
    let expectations: Value = serde_json::from_slice(&read_contract(
        "examples/invalid/case-manifest/expectations.json",
    ))
    .unwrap();
    let names: Vec<String> = expectations.as_object().unwrap().keys().cloned().collect();
    assert!(names.len() >= 9);
    for name in &names {
        let bytes = read_contract(&format!("examples/invalid/case-manifest/{name}"));
        let dir = TempDir::new("example-invalid");
        write_bundle(
            dir.path(),
            &bytes,
            Some(&signer.sign(&bytes)),
            &Default::default(),
        )
        .unwrap();
        let err = load_bundle(dir.path(), &ring, &LoadPolicy::signed())
            .expect_err(&format!("{name} must be refused"));
        let expected = if name == "bundle-format-2.json" {
            CaseSyncError::UnsupportedFormat
        } else {
            CaseSyncError::ManifestInvalid
        };
        assert_eq!(err.code(), expected, "{name}: {err:?}");
        if name == "blob-path-traversal.json" {
            assert!(matches!(err, BundleError::UnsafeBlobPath { .. }), "{err:?}");
        }
        if name == "study-without-attestation.json" {
            assert_eq!(err, BundleError::MissingDeidAttestation);
        }
    }
    for name in [
        "synthetic-phantom.json",
        "deidentified-study-view-only.json",
    ] {
        let bytes = read_contract(&format!("examples/valid/case-manifest/{name}"));
        let dir = TempDir::new("example-valid");
        write_bundle(
            dir.path(),
            &bytes,
            Some(&signer.sign(&bytes)),
            &Default::default(),
        )
        .unwrap();
        let err = load_bundle(dir.path(), &ring, &LoadPolicy::signed()).unwrap_err();
        assert!(
            matches!(err, BundleError::BlobMissing { .. }),
            "{name}: {err:?}"
        );
        assert_eq!(err.step(), 8);
    }
}

#[test]
fn manifest_with_byte_order_mark_or_duplicate_keys_is_malformed() {
    let signer = TestSigner::generate(KEY_ID);
    let ring = signer.key_ring();
    let b = BundleBuilder::phantom(KEY_ID);
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend(b.manifest_bytes());
    let text = String::from_utf8(b.manifest_bytes()).unwrap();
    let dup = text.replacen("{", "{\n  \"units\": \"m\",", 1).into_bytes();
    for bytes in [bom, dup, b"[]".to_vec(), vec![0xff, 0xfe]] {
        let dir = TempDir::new("load-malformed");
        write_bundle(dir.path(), &bytes, Some(&signer.sign(&bytes)), &b.blobs).unwrap();
        let err = load_bundle(dir.path(), &ring, &LoadPolicy::signed()).unwrap_err();
        assert!(matches!(err, BundleError::ManifestMalformed(_)), "{err:?}");
        assert_eq!(err.step(), 1);
    }
    let _ = json!(null);
}
