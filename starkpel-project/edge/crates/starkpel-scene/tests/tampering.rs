//! Tampered bundles: each one is refused with its own error, at the step of the contract
//! table (`specs/case-bundle.md`, section 6), and never yields a `CaseData`.
//! RNF-11 / RNF-23: no tampered bundle is loaded.

mod common;

use common::{phantom, write_signed, Written, KEY_ID};
use serde_json::json;
use starkpel_core::crypto::KeyRing;
use starkpel_core::mqtt::CaseSyncError;
use starkpel_scene::test_support::{f32_bytes, BundleBuilder, TempDir, TestSigner};
use starkpel_scene::{
    load_bundle, BundleError, BundleFile, CaseData, LoadPolicy, UnsafeFileReason, UnsafePathReason,
};

/// Builds the phantom, lets `edit` change it, signs and loads it.
fn variant(
    tag: &str,
    edit: impl FnOnce(&mut BundleBuilder),
) -> (Written, Result<CaseData, BundleError>) {
    let mut b = BundleBuilder::phantom(KEY_ID);
    edit(&mut b);
    let w = write_signed(&b, TestSigner::generate(KEY_ID), tag);
    let r = w.load();
    (w, r)
}

fn expect_err(r: Result<CaseData, BundleError>) -> BundleError {
    match r {
        Ok(_) => panic!("a tampered bundle produced a CaseData"),
        Err(e) => e,
    }
}

#[test]
fn changed_byte_in_a_blob() {
    let w = phantom("tamper-byte");
    let path = w.path().join("blobs/endo_positions.bin");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[5] ^= 0x01;
    std::fs::write(&path, bytes).unwrap();
    let e = expect_err(w.load());
    assert!(
        matches!(&e, BundleError::BlobHashMismatch { name, .. } if name.as_str() == "endo_positions"),
        "{e:?}"
    );
    assert_eq!((e.step(), e.code()), (8, CaseSyncError::HashMismatch));
}

#[test]
fn manifest_edited_after_signing() {
    let w = phantom("tamper-manifest");
    let path = w.path().join("manifest.json");
    let text = std::fs::read_to_string(&path).unwrap();
    let edited = text.replacen("\"Test phantom\"", "\"Test phantoM\"", 1);
    assert_ne!(text, edited);
    std::fs::write(&path, edited).unwrap();
    let e = expect_err(w.load());
    assert_eq!(e, BundleError::SignatureMismatch);
    assert_eq!((e.step(), e.code()), (4, CaseSyncError::SignatureInvalid));
}

#[test]
fn signature_from_another_key() {
    let w = phantom("tamper-otherkey");
    let intruder = TestSigner::generate(KEY_ID);
    let bytes = std::fs::read(w.path().join("manifest.json")).unwrap();
    std::fs::write(w.path().join("manifest.sig"), intruder.sign(&bytes)).unwrap();
    let e = expect_err(w.load());
    assert_eq!(e, BundleError::SignatureMismatch);
    assert_eq!(e.code(), CaseSyncError::SignatureInvalid);
}

#[test]
fn unknown_key_id() {
    let w = phantom("tamper-unknownkey");
    let other = TestSigner::generate("another-key");
    let e = expect_err(load_bundle(
        w.path(),
        &other.key_ring(),
        &LoadPolicy::signed(),
    ));
    assert!(
        matches!(&e, BundleError::UnknownKey(k) if k.as_str() == KEY_ID),
        "{e:?}"
    );
    assert_eq!((e.step(), e.code()), (3, CaseSyncError::UnknownKey));
    let e = expect_err(load_bundle(
        w.path(),
        &KeyRing::new(),
        &LoadPolicy::signed(),
    ));
    assert!(matches!(e, BundleError::UnknownKey(_)));
}

#[test]
fn missing_or_wrong_length_signature() {
    let w = phantom("tamper-siglen");
    std::fs::write(w.path().join("manifest.sig"), [0u8; 63]).unwrap();
    assert_eq!(expect_err(w.load()), BundleError::SignatureLength(63));
    std::fs::write(w.path().join("manifest.sig"), [0u8; 65]).unwrap();
    assert_eq!(expect_err(w.load()), BundleError::SignatureLength(65));
    std::fs::remove_file(w.path().join("manifest.sig")).unwrap();
    let e = expect_err(w.load());
    assert_eq!(e, BundleError::SignatureMissing);
    assert_eq!(e.code(), CaseSyncError::SignatureInvalid);
}

#[test]
fn truncated_blob_and_blob_with_extra_bytes() {
    let w = phantom("tamper-size");
    let path = w.path().join("blobs/sim_tets.bin");
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
    let e = expect_err(w.load());
    assert!(
        matches!(&e, BundleError::BlobSizeMismatch { name, expected: 96, actual: 95 } if name.as_str() == "sim_tets"),
        "{e:?}"
    );
    assert_eq!((e.step(), e.code()), (8, CaseSyncError::HashMismatch));
    let mut longer = bytes.clone();
    longer.push(0);
    std::fs::write(&path, longer).unwrap();
    let e = expect_err(w.load());
    assert!(
        matches!(
            e,
            BundleError::BlobSizeMismatch {
                expected: 96,
                actual: 97,
                ..
            }
        ),
        "{e:?}"
    );
}

#[test]
fn missing_blob() {
    let w = phantom("tamper-missing");
    std::fs::remove_file(w.path().join("blobs/sim_fixed.bin")).unwrap();
    let e = expect_err(w.load());
    assert!(
        matches!(&e, BundleError::BlobMissing { name } if name.as_str() == "sim_fixed"),
        "{e:?}"
    );
    assert_eq!(e.code(), CaseSyncError::HashMismatch);
}

#[test]
fn shape_mismatch() {
    // Declared size is not 4 × prod(shape).
    let (_w, r) = variant("tamper-shape1", |b| {
        b.manifest["blobs"]["sim_nodes"]["shape"] = json!([7, 3]);
    });
    let e = expect_err(r);
    assert!(matches!(e, BundleError::ManifestConstraint(_)), "{e:?}");
    assert_eq!((e.step(), e.code()), (7, CaseSyncError::ManifestInvalid));

    // Positions recorded for fewer phases than the cycle has (sizes consistent).
    let (_w, r) = variant("tamper-shape2", |b| {
        let values: Vec<f32> = vec![0.0; 2 * 8 * 3];
        b.set_blob_f32("endo_positions", &[2, 8, 3], &values);
    });
    let e = expect_err(r);
    assert!(matches!(e, BundleError::ManifestConstraint(_)), "{e:?}");

    // Triangles described as a [T, 4] array.
    let (_w, r) = variant("tamper-shape3", |b| {
        b.set_blob_u32("endo_indices", &[3, 4], &[0; 12]);
    });
    let e = expect_err(r);
    assert_eq!(e.code(), CaseSyncError::ManifestInvalid, "{e:?}");
    assert!(e.step() == 6 || e.step() == 7, "{e:?}");
}

#[test]
fn index_out_of_range() {
    let (_w, r) = variant("tamper-index1", |b| {
        let mut tris = starkpel_scene::test_support::CUBE_TRIANGLES;
        tris[3][1] = 8;
        b.set_blob_u32("endo_indices", &[12, 3], tris.as_flattened());
    });
    let e = expect_err(r);
    assert!(
        matches!(&e, BundleError::IndexOutOfRange { blob, element: 10, value: 8, limit: 8 } if blob.as_str() == "endo_indices"),
        "{e:?}"
    );
    assert_eq!((e.step(), e.code()), (9, CaseSyncError::ManifestInvalid));

    let (_w, r) = variant("tamper-index2", |b| {
        b.set_blob_u32("sim_fixed", &[4], &[0, 1, 2, 8]);
    });
    let e = expect_err(r);
    assert!(
        matches!(&e, BundleError::IndexOutOfRange { blob, value: 8, .. } if blob.as_str() == "sim_fixed"),
        "{e:?}"
    );

    let (_w, r) = variant("tamper-index3", |b| {
        b.set_blob_u32("sim_tets", &[1, 4], &[0, 1, 2, u32::MAX]);
    });
    let e = expect_err(r);
    assert!(
        matches!(&e, BundleError::IndexOutOfRange { blob, .. } if blob.as_str() == "sim_tets"),
        "{e:?}"
    );
}

#[test]
fn nan_or_infinity_in_positions() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let (_w, r) = variant("tamper-nan", |b| {
            let mut bytes = b.blobs["endo_positions"].clone();
            bytes[16..20].copy_from_slice(&bad.to_le_bytes());
            b.blobs.insert("endo_positions".into(), bytes);
            b.refresh_descriptors();
        });
        let e = expect_err(r);
        assert!(
            matches!(&e, BundleError::NonFiniteValue { blob, element: 4 } if blob.as_str() == "endo_positions"),
            "{e:?}"
        );
        assert_eq!((e.step(), e.code()), (9, CaseSyncError::ManifestInvalid));
    }
    let (_w, r) = variant("tamper-nan-nodes", |b| {
        let mut nodes = vec![0.0f32; 24];
        nodes[23] = f32::NAN;
        b.blobs.insert("sim_nodes".into(), f32_bytes(&nodes));
        b.refresh_descriptors();
    });
    assert!(matches!(
        expect_err(r),
        BundleError::NonFiniteValue { element: 23, .. }
    ));
}

#[test]
fn tetrahedra_and_triangles_content_rules() {
    let (_w, r) = variant("tamper-tet-orient", |b| {
        b.set_blob_u32("sim_tets", &[1, 4], &[0, 2, 1, 4]);
    });
    let e = expect_err(r);
    assert!(
        matches!(
            e,
            BundleError::TetrahedronNotPositive { tetrahedron: 0, .. }
        ),
        "{e:?}"
    );

    let (_w, r) = variant("tamper-tet-repeat", |b| {
        b.set_blob_u32("sim_tets", &[1, 4], &[0, 1, 1, 4]);
    });
    assert!(matches!(
        expect_err(r),
        BundleError::RepeatedTetrahedronNode { tetrahedron: 0, .. }
    ));

    let (_w, r) = variant("tamper-fixed-order", |b| {
        b.set_blob_u32("sim_fixed", &[4], &[0, 2, 2, 3]);
    });
    assert!(matches!(
        expect_err(r),
        BundleError::FixedNodesNotIncreasing { element: 2, .. }
    ));

    let (_w, r) = variant("tamper-tri-repeat", |b| {
        let mut tris = starkpel_scene::test_support::CUBE_TRIANGLES;
        tris[5] = [1, 1, 4];
        b.set_blob_u32("endo_indices", &[12, 3], tris.as_flattened());
    });
    assert!(matches!(
        expect_err(r),
        BundleError::RepeatedTriangleVertex { triangle: 5, .. }
    ));
}

#[test]
fn path_with_parent_component() {
    for (path, reason) in [
        ("../sim_nodes.bin", UnsafePathReason::ParentComponent),
        (
            "blobs/../../sim_nodes.bin",
            UnsafePathReason::ParentComponent,
        ),
        ("/etc/passwd", UnsafePathReason::Absolute),
    ] {
        let (_w, r) = variant("tamper-dotdot", |b| {
            b.manifest["blobs"]["sim_nodes"]["path"] = json!(path);
        });
        let e = expect_err(r);
        assert!(
            matches!(&e, BundleError::UnsafeBlobPath { name, reason: got, .. } if name == "sim_nodes" && *got == reason),
            "{path}: {e:?}"
        );
        assert_eq!((e.step(), e.code()), (6, CaseSyncError::ManifestInvalid));
    }
}

#[cfg(unix)]
#[test]
fn symlink_pointing_outside() {
    use std::os::unix::fs::symlink;
    let w = phantom("tamper-symlink");
    let outside = TempDir::new("tamper-outside");
    let blob = w.path().join("blobs/sim_nodes.bin");
    let copy = outside.join("sim_nodes.bin");
    std::fs::copy(&blob, &copy).unwrap();
    std::fs::remove_file(&blob).unwrap();
    symlink(&copy, &blob).unwrap();
    let e = expect_err(w.load());
    assert!(
        matches!(&e, BundleError::UnsafeFile { file: BundleFile::Blob(n), reason: UnsafeFileReason::SymlinkOutsideBundle } if n.as_str() == "sim_nodes"),
        "{e:?}"
    );
    assert_eq!(e.step(), 8);

    // A link that stays inside the bundle is refused as well.
    std::fs::remove_file(&blob).unwrap();
    std::fs::copy(&copy, w.path().join("nodes-elsewhere.bin")).unwrap();
    symlink(w.path().join("nodes-elsewhere.bin"), &blob).unwrap();
    let e = expect_err(w.load());
    assert!(
        matches!(
            e,
            BundleError::UnsafeFile {
                reason: UnsafeFileReason::SymlinkInsideBundle,
                ..
            }
        ),
        "{e:?}"
    );

    // The whole blobs directory replaced by a link to the outside.
    let w = phantom("tamper-symlink-dir");
    let moved = outside.join("blobs");
    std::fs::rename(w.path().join("blobs"), &moved).unwrap();
    symlink(&moved, w.path().join("blobs")).unwrap();
    let e = expect_err(w.load());
    assert!(
        matches!(
            e,
            BundleError::UnsafeFile {
                file: BundleFile::BlobsDirectory,
                reason: UnsafeFileReason::SymlinkOutsideBundle
            }
        ),
        "{e:?}"
    );

    // manifest.sig as a link to a valid signature outside.
    let w = phantom("tamper-symlink-sig");
    let sig = outside.join("manifest.sig");
    std::fs::copy(w.path().join("manifest.sig"), &sig).unwrap();
    std::fs::remove_file(w.path().join("manifest.sig")).unwrap();
    symlink(&sig, w.path().join("manifest.sig")).unwrap();
    let e = expect_err(w.load());
    assert!(
        matches!(
            e,
            BundleError::UnsafeFile {
                file: BundleFile::Signature,
                ..
            }
        ),
        "{e:?}"
    );
}

#[test]
fn missing_deid_attestation() {
    let mut b = BundleBuilder::view_only_study(KEY_ID);
    b.manifest["deid_attestation"] = json!(null);
    let w = write_signed(&b, TestSigner::generate(KEY_ID), "tamper-deid");
    let e = expect_err(w.load());
    assert_eq!(e, BundleError::MissingDeidAttestation);
    assert_eq!((e.step(), e.code()), (6, CaseSyncError::ManifestInvalid));

    let mut b = BundleBuilder::view_only_study(KEY_ID);
    b.manifest
        .as_object_mut()
        .unwrap()
        .remove("deid_attestation");
    let w = write_signed(&b, TestSigner::generate(KEY_ID), "tamper-deid2");
    assert_eq!(expect_err(w.load()), BundleError::MissingDeidAttestation);
}

#[test]
fn unknown_bundle_format() {
    for (format, number) in [
        (json!(2), 2),
        (json!(0), 0),
        (json!(4294967296u64), 4294967296),
    ] {
        let (_w, r) = variant("tamper-format", |b| {
            b.manifest["bundle_format"] = format.clone()
        });
        let e = expect_err(r);
        assert_eq!(e, BundleError::UnsupportedFormat(number));
        assert_eq!((e.step(), e.code()), (2, CaseSyncError::UnsupportedFormat));
    }
    // Not an integer at all: the manifest is not a manifest.
    let (_w, r) = variant("tamper-format-text", |b| {
        b.manifest["bundle_format"] = json!("1")
    });
    let e = expect_err(r);
    assert!(matches!(e, BundleError::ManifestSchema(_)), "{e:?}");
    assert_eq!(e.code(), CaseSyncError::ManifestInvalid);
    // Refused before the key is even looked up.
    let mut b = BundleBuilder::phantom(KEY_ID);
    b.manifest["bundle_format"] = json!(2);
    let dir = TempDir::new("tamper-format-nokey");
    b.write(dir.path(), None).unwrap();
    let e = expect_err(load_bundle(
        dir.path(),
        &KeyRing::new(),
        &LoadPolicy::signed(),
    ));
    assert_eq!(e, BundleError::UnsupportedFormat(2));
}

#[test]
fn unknown_member_and_bad_values_are_schema_errors() {
    let (_w, r) = variant("tamper-member", |b| b.manifest["surprise"] = json!(1));
    let e = expect_err(r);
    assert!(matches!(e, BundleError::ManifestSchema(_)), "{e:?}");
    assert_eq!((e.step(), e.code()), (6, CaseSyncError::ManifestInvalid));

    let (_w, r) = variant("tamper-units", |b| b.manifest["units"] = json!("mm"));
    assert!(matches!(expect_err(r), BundleError::ManifestSchema(_)));
}
