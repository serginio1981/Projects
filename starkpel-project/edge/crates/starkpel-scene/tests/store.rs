//! Content-addressed case store (UC-24: cases received through the shadow; UC-21: stored
//! cases verified again when read).

mod common;

use common::{phantom, write_signed, KEY_ID};
use starkpel_core::crypto::{sha256_hex, Sha256Hex};
use starkpel_core::mqtt::CaseSyncError;
use starkpel_scene::test_support::{BundleBuilder, TempDir, TestSigner};
use starkpel_scene::{AddStatus, BundleError, CaseStore, LoadPolicy, StoreError};

fn manifest_sha(dir: &std::path::Path) -> Sha256Hex {
    Sha256Hex::parse(&sha256_hex(
        &std::fs::read(dir.join("manifest.json")).unwrap(),
    ))
    .unwrap()
}

#[test]
fn add_is_idempotent_and_get_verifies() {
    let w = phantom("store-src");
    let root = TempDir::new("store-root");
    let store = CaseStore::open(root.path(), w.signer.key_ring(), LoadPolicy::signed()).unwrap();
    assert!(store.list().unwrap().is_empty());

    let first = store.add(w.path()).expect("added");
    let sha = manifest_sha(w.path());
    assert_eq!(first.manifest_sha256, sha);
    assert_eq!(first.status, AddStatus::Added);
    assert!(first.case.signature_verified());

    let second = store.add(w.path()).expect("added again");
    assert_eq!(second.status, AddStatus::AlreadyPresent);
    assert_eq!(second.manifest_sha256, sha);
    assert_eq!(store.list().unwrap(), vec![sha]);
    assert!(store.contains(&sha));

    let case = store.get(&sha).expect("stored case verifies");
    assert_eq!(case.manifest_sha256(), sha);
    assert_eq!(case.manifest_bytes(), first.case.manifest_bytes());

    // Only the listed files are stored.
    let dir = root.path().join("cases").join(sha.to_hex());
    let mut names: Vec<String> = std::fs::read_dir(dir.join("blobs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names.len(), 7);
    assert!(dir.join("manifest.sig").is_file());

    // A second case lives beside the first; the list is sorted.
    let mut b = BundleBuilder::phantom(KEY_ID);
    b.manifest["case_version"] = serde_json::json!(2);
    let w2 = write_signed(&b, TestSigner::generate(KEY_ID), "store-src2");
    let store2 = CaseStore::open(root.path(), w2.signer.key_ring(), LoadPolicy::signed()).unwrap();
    let other = store2.add(w2.path()).unwrap().manifest_sha256;
    let mut expected = vec![sha, other];
    expected.sort();
    assert_eq!(store2.list().unwrap(), expected);
}

#[test]
fn invalid_bundles_are_not_stored() {
    let w = phantom("store-invalid");
    let path = w.path().join("blobs/endo_indices.bin");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[0] ^= 0xff;
    std::fs::write(&path, bytes).unwrap();
    let root = TempDir::new("store-invalid-root");
    let store = CaseStore::open(root.path(), w.signer.key_ring(), LoadPolicy::signed()).unwrap();
    let err = store.add(w.path()).unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::Rejected(BundleError::BlobHashMismatch { .. })
        ),
        "{err:?}"
    );
    assert_eq!(err.code(), Some(CaseSyncError::HashMismatch));
    assert!(store.list().unwrap().is_empty());
    assert_eq!(std::fs::read_dir(root.join("tmp")).unwrap().count(), 0);

    // Unknown key.
    let good = phantom("store-unknown-key");
    let other = TestSigner::generate("other-key");
    let store = CaseStore::open(root.path(), other.key_ring(), LoadPolicy::signed()).unwrap();
    let err = store.add(good.path()).unwrap_err();
    assert_eq!(err.code(), Some(CaseSyncError::UnknownKey));
    assert!(store.list().unwrap().is_empty());
}

#[test]
fn recovers_from_an_interrupted_write() {
    let w = phantom("store-crash-src");
    let root = TempDir::new("store-crash");
    let sha = manifest_sha(w.path());
    {
        let store =
            CaseStore::open(root.path(), w.signer.key_ring(), LoadPolicy::signed()).unwrap();
        store.add(w.path()).unwrap();
    }
    // Simulate a crash during a later add: a half-written staging directory in tmp/, and a
    // stored case whose blob was cut short.
    let staging = root.join("tmp/add-12345-0-0");
    std::fs::create_dir_all(staging.join("blobs")).unwrap();
    std::fs::write(staging.join("manifest.json"), b"{\"bundle_").unwrap();
    std::fs::write(root.join("tmp/stray-file"), b"x").unwrap();
    let stored_blob = root.join(&format!("cases/{}/blobs/sim_nodes.bin", sha.to_hex()));
    let bytes = std::fs::read(&stored_blob).unwrap();
    std::fs::write(&stored_blob, &bytes[..10]).unwrap();

    let store = CaseStore::open(root.path(), w.signer.key_ring(), LoadPolicy::signed()).unwrap();
    assert_eq!(
        std::fs::read_dir(root.join("tmp")).unwrap().count(),
        0,
        "tmp/ cleaned"
    );
    let err = store.get(&sha).unwrap_err();
    assert!(
        matches!(
            &err,
            StoreError::Corrupt {
                error: BundleError::BlobSizeMismatch { .. },
                ..
            }
        ),
        "{err:?}"
    );
    // Adding the bundle again replaces the damaged copy.
    let outcome = store.add(w.path()).unwrap();
    assert_eq!(outcome.status, AddStatus::Replaced);
    store.get(&sha).expect("verifies after the repair");
    assert_eq!(store.list().unwrap(), vec![sha]);
    assert_eq!(std::fs::read_dir(root.join("tmp")).unwrap().count(), 0);
}

#[test]
fn removal_is_idempotent() {
    let w = phantom("store-remove-src");
    let root = TempDir::new("store-remove");
    let store = CaseStore::open(root.path(), w.signer.key_ring(), LoadPolicy::signed()).unwrap();
    let sha = store.add(w.path()).unwrap().manifest_sha256;
    assert!(store.remove(&sha).unwrap());
    assert!(!store.remove(&sha).unwrap());
    assert!(store.list().unwrap().is_empty());
    assert!(matches!(store.get(&sha), Err(StoreError::NotFound(s)) if s == sha));
    assert_eq!(store.get(&sha).unwrap_err().code(), None);
    // And it can be added again.
    assert_eq!(store.add(w.path()).unwrap().status, AddStatus::Added);
}

#[test]
fn foreign_entries_are_ignored_by_list() {
    let w = phantom("store-foreign-src");
    let root = TempDir::new("store-foreign");
    let store = CaseStore::open(root.path(), w.signer.key_ring(), LoadPolicy::signed()).unwrap();
    std::fs::create_dir_all(root.join("cases/not-a-hash")).unwrap();
    std::fs::create_dir_all(root.join(&format!("cases/{}", "A".repeat(64)))).unwrap();
    std::fs::write(root.join(&format!("cases/{}", "a".repeat(64))), b"file").unwrap();
    assert!(store.list().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn a_linked_case_directory_is_refused() {
    let w = phantom("store-link-src");
    let root = TempDir::new("store-link");
    let store = CaseStore::open(root.path(), w.signer.key_ring(), LoadPolicy::signed()).unwrap();
    let sha = manifest_sha(w.path());
    std::os::unix::fs::symlink(w.path(), root.join(&format!("cases/{}", sha.to_hex()))).unwrap();
    assert!(matches!(store.get(&sha), Err(StoreError::UnsafeEntry(_))));
    // `add` moves the link out of the way and stores a real copy.
    assert_eq!(store.add(w.path()).unwrap().status, AddStatus::Replaced);
    assert!(
        w.path().join("manifest.json").is_file(),
        "the link target is untouched"
    );
    store.get(&sha).unwrap();
}

#[test]
fn get_checks_the_content_against_its_key() {
    // Two valid cases whose directories are swapped on disk: each directory still holds a
    // bundle that verifies, but not the one its name promises. `get` must notice (step 5).
    let a = phantom("store-swap-a");
    let mut b = BundleBuilder::phantom(KEY_ID);
    b.manifest["case_version"] = serde_json::json!(2);
    let b_dir = TempDir::new("store-swap-b");
    b.write(b_dir.path(), Some(&a.signer)).unwrap();
    let root = TempDir::new("store-swap");
    let store = CaseStore::open(root.path(), a.signer.key_ring(), LoadPolicy::signed()).unwrap();
    let sha_a = store.add(a.path()).unwrap().manifest_sha256;
    let sha_b = store.add(b_dir.path()).unwrap().manifest_sha256;
    assert_ne!(sha_a, sha_b);

    let dir = |sha: &Sha256Hex| root.join(&format!("cases/{}", sha.to_hex()));
    let parked = root.join("parked");
    std::fs::rename(dir(&sha_a), &parked).unwrap();
    std::fs::rename(dir(&sha_b), dir(&sha_a)).unwrap();
    std::fs::rename(&parked, dir(&sha_b)).unwrap();

    for (asked, found) in [(sha_a, sha_b), (sha_b, sha_a)] {
        let err = store.get(&asked).unwrap_err();
        assert_eq!(
            err,
            StoreError::Corrupt {
                sha: asked,
                error: BundleError::ManifestHashMismatch {
                    expected: asked,
                    actual: found,
                },
            }
        );
        assert_eq!(err.code(), Some(CaseSyncError::HashMismatch));
    }
    // `add` repairs a directory that holds the wrong case.
    assert_eq!(store.add(a.path()).unwrap().status, AddStatus::Replaced);
    assert_eq!(store.get(&sha_a).unwrap().manifest_sha256(), sha_a);
}
