//! Load policy: size limits, step 5 (expected `manifest_sha256`) under both signature
//! policies, key usage, and the order of the steps when a bundle has several faults at once
//! (`specs/case-bundle.md`, section 6: the first failing step is the one reported).

mod common;

use common::{phantom, write_signed, Written, KEY_ID};
use serde_json::json;
use starkpel_core::crypto::{sha256_hex, KeyRing, KeyUsage, Sha256Hex};
use starkpel_core::mqtt::CaseSyncError;
use starkpel_scene::test_support::{BundleBuilder, TempDir, TestSigner};
use starkpel_scene::{load_bundle, BundleError, LoadPolicy};

fn manifest_sha(w: &Written) -> Sha256Hex {
    let bytes = std::fs::read(w.path().join("manifest.json")).unwrap();
    Sha256Hex::parse(&sha256_hex(&bytes)).unwrap()
}

fn other_sha() -> Sha256Hex {
    Sha256Hex::parse(&"0".repeat(64)).unwrap()
}

/// `(name, byte_length)` of every blob of the written manifest.
fn blob_sizes(w: &Written) -> Vec<(String, u64)> {
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(w.path().join("manifest.json")).unwrap()).unwrap();
    manifest["blobs"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, blob)| (name.clone(), blob["byte_length"].as_u64().unwrap()))
        .collect()
}

#[test]
fn manifest_size_limit() {
    let w = phantom("policy-manifest-size");
    let size = std::fs::metadata(w.path().join("manifest.json"))
        .unwrap()
        .len();
    let policy = |limit: u64| LoadPolicy {
        max_manifest_bytes: limit,
        ..LoadPolicy::signed()
    };
    let e = load_bundle(w.path(), &w.ring, &policy(size - 1)).unwrap_err();
    assert_eq!(
        e,
        BundleError::ManifestTooLarge {
            size,
            limit: size - 1
        }
    );
    assert_eq!((e.step(), e.code()), (1, CaseSyncError::ManifestInvalid));
    load_bundle(w.path(), &w.ring, &policy(size)).expect("a manifest at the limit loads");
}

#[test]
fn blob_size_limit_is_checked_before_reading() {
    let w = phantom("policy-blob-size");
    let (largest_name, largest) = blob_sizes(&w)
        .into_iter()
        .max_by_key(|(_, len)| *len)
        .unwrap();
    let policy = |limit: u64| LoadPolicy {
        max_blob_bytes: limit,
        ..LoadPolicy::signed()
    };
    load_bundle(w.path(), &w.ring, &policy(largest)).expect("blobs at the limit load");

    let e = load_bundle(w.path(), &w.ring, &policy(largest - 1)).unwrap_err();
    assert!(
        matches!(&e, BundleError::BlobTooLarge { name, byte_length, limit }
            if name.as_str() == largest_name && *byte_length == largest && *limit == largest - 1),
        "{e:?}"
    );
    assert_eq!((e.step(), e.code()), (8, CaseSyncError::ManifestInvalid));

    // The declared size is refused before the file is opened: with the file gone the error is
    // still the limit, not a missing blob.
    std::fs::remove_file(w.path().join(format!("blobs/{largest_name}.bin"))).unwrap();
    let e = load_bundle(w.path(), &w.ring, &policy(largest - 1)).unwrap_err();
    assert!(matches!(e, BundleError::BlobTooLarge { .. }), "{e:?}");
}

#[test]
fn bundle_size_limit() {
    let w = phantom("policy-bundle-size");
    let sizes = blob_sizes(&w);
    let total: u64 = sizes.iter().map(|(_, len)| len).sum();
    let largest = sizes.iter().map(|(_, len)| *len).max().unwrap();
    assert!(total > largest, "the per-blob limit does not interfere");
    let policy = |limit: u64| LoadPolicy {
        max_bundle_bytes: limit,
        ..LoadPolicy::signed()
    };
    load_bundle(w.path(), &w.ring, &policy(total)).expect("a bundle at the limit loads");
    let e = load_bundle(w.path(), &w.ring, &policy(total - 1)).unwrap_err();
    assert_eq!(
        e,
        BundleError::BundleTooLarge {
            total,
            limit: total - 1
        }
    );
    assert_eq!((e.step(), e.code()), (8, CaseSyncError::ManifestInvalid));
}

#[test]
fn expected_hash_is_checked_with_and_without_signature() {
    let w = phantom("policy-step5");
    let sha = manifest_sha(&w);
    for base in [LoadPolicy::signed(), LoadPolicy::allow_unsigned()] {
        let case = load_bundle(w.path(), &w.ring, &base.clone().expecting(sha)).unwrap();
        assert_eq!(case.manifest_sha256(), sha);
        let e = load_bundle(w.path(), &w.ring, &base.clone().expecting(other_sha())).unwrap_err();
        assert_eq!(
            e,
            BundleError::ManifestHashMismatch {
                expected: other_sha(),
                actual: sha
            },
            "{:?}",
            base.signature
        );
        assert_eq!((e.step(), e.code()), (5, CaseSyncError::HashMismatch));
    }
    // Unsigned development bundles also go through step 5.
    let dir = TempDir::new("policy-step5-unsigned");
    BundleBuilder::phantom(KEY_ID)
        .write(dir.path(), None)
        .unwrap();
    let e = load_bundle(
        dir.path(),
        &KeyRing::new(),
        &LoadPolicy::allow_unsigned().expecting(other_sha()),
    )
    .unwrap_err();
    assert!(
        matches!(e, BundleError::ManifestHashMismatch { .. }),
        "{e:?}"
    );
}

#[test]
fn a_key_without_the_bundle_usage_is_unknown() {
    let w = phantom("policy-usage");
    let mut ring = KeyRing::new();
    ring.insert(
        w.signer.key_id().clone(),
        &w.signer.public_key(),
        &[KeyUsage::Ticket, KeyUsage::Ota],
    )
    .unwrap();
    let e = load_bundle(w.path(), &ring, &LoadPolicy::signed()).unwrap_err();
    assert!(matches!(e, BundleError::UnknownKey(_)), "{e:?}");
    assert_eq!((e.step(), e.code()), (3, CaseSyncError::UnknownKey));
}

#[test]
fn the_first_failing_step_is_reported() {
    // Step 4 before step 5: a forged signature and a wrong expected hash.
    let w = phantom("policy-order-4-5");
    std::fs::write(w.path().join("manifest.sig"), [7u8; 64]).unwrap();
    let e = load_bundle(
        w.path(),
        &w.ring,
        &LoadPolicy::signed().expecting(other_sha()),
    )
    .unwrap_err();
    assert_eq!(e, BundleError::SignatureMismatch);

    // Step 3 before step 5: an unknown key and a wrong expected hash.
    let w = phantom("policy-order-3-5");
    let stranger = TestSigner::generate("someone-else");
    let e = load_bundle(
        w.path(),
        &stranger.key_ring(),
        &LoadPolicy::signed().expecting(other_sha()),
    )
    .unwrap_err();
    assert!(matches!(e, BundleError::UnknownKey(_)), "{e:?}");

    // Step 2 before steps 3 to 5.
    let mut b = BundleBuilder::phantom(KEY_ID);
    b.manifest["bundle_format"] = json!(2);
    let w = write_signed(&b, TestSigner::generate(KEY_ID), "policy-order-2");
    let e = load_bundle(
        w.path(),
        &TestSigner::generate("someone-else").key_ring(),
        &LoadPolicy::signed().expecting(other_sha()),
    )
    .unwrap_err();
    assert_eq!(e, BundleError::UnsupportedFormat(2));

    // Step 5 before step 6 (schema) and step 8 (blobs): a signed manifest that breaks the
    // schema, with a damaged blob, and a wrong expected hash.
    let mut b = BundleBuilder::phantom(KEY_ID);
    b.manifest["case_version"] = json!(0);
    let w = write_signed(&b, TestSigner::generate(KEY_ID), "policy-order-5-6");
    let blob = w.path().join("blobs/endo_indices.bin");
    let mut bytes = std::fs::read(&blob).unwrap();
    bytes[0] ^= 0xff;
    std::fs::write(&blob, bytes).unwrap();
    let e = load_bundle(
        w.path(),
        &w.ring,
        &LoadPolicy::signed().expecting(other_sha()),
    )
    .unwrap_err();
    assert!(
        matches!(e, BundleError::ManifestHashMismatch { .. }),
        "{e:?}"
    );
    // With the right hash the schema error (step 6) comes before the damaged blob (step 8).
    let sha = manifest_sha(&w);
    let e = load_bundle(w.path(), &w.ring, &LoadPolicy::signed().expecting(sha)).unwrap_err();
    assert!(matches!(e, BundleError::ManifestSchema(_)), "{e:?}");
}
