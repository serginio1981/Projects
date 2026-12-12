//! Helpers shared by the integration tests.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use serde_json::Value;
use starkpel_core::crypto::KeyRing;
use starkpel_scene::test_support::{BundleBuilder, TempDir, TestSigner};
use starkpel_scene::{load_bundle, BundleError, CaseData, LoadPolicy};

/// Root of the language-independent contracts.
pub const CONTRACTS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../contracts");

/// Key identifier used by the tests.
pub const KEY_ID: &str = "scene-test-key";

/// Path of a contract file.
pub fn contract_path(relative: &str) -> PathBuf {
    Path::new(CONTRACTS_DIR).join(relative)
}

/// Reads a contract file; a missing file fails the test with its name.
pub fn read_contract(relative: &str) -> Vec<u8> {
    std::fs::read(contract_path(relative))
        .unwrap_or_else(|e| panic!("contract file `{relative}` cannot be read: {e}"))
}

/// A validator for `case-manifest.schema.json` with every contract schema registered.
pub fn manifest_validator() -> jsonschema::Validator {
    let dir = contract_path("jsonschema");
    let mut options = jsonschema::options();
    let mut root = None;
    for entry in std::fs::read_dir(&dir).expect("contracts/jsonschema is readable") {
        let path = entry.expect("directory entry").path();
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        let Some(name) = file.strip_suffix(".schema.json") else {
            continue;
        };
        let schema: Value =
            serde_json::from_slice(&std::fs::read(&path).expect("schema readable")).expect("JSON");
        if name == "case-manifest" {
            root = Some(schema.clone());
        }
        let resource = jsonschema::Resource::from_contents(schema).expect("schema resource");
        options.with_resource(format!("urn:starkpel:contracts:v1:{name}"), resource);
    }
    options
        .build(&root.expect("case-manifest schema present"))
        .expect("case-manifest schema compiles")
}

/// A bundle written to a fresh directory, with the key that signed it.
pub struct Written {
    pub dir: TempDir,
    pub signer: TestSigner,
    pub ring: KeyRing,
}

impl Written {
    /// Bundle directory.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Loads it with the signature required.
    pub fn load(&self) -> Result<CaseData, BundleError> {
        load_bundle(self.path(), &self.ring, &LoadPolicy::signed())
    }
}

/// Writes `builder` signed with a fresh key whose id is [`KEY_ID`].
pub fn write_signed(builder: &BundleBuilder, signer: TestSigner, tag: &str) -> Written {
    let dir = TempDir::new(tag);
    builder
        .write(dir.path(), Some(&signer))
        .expect("bundle written");
    let ring = signer.key_ring();
    Written { dir, signer, ring }
}

/// The phantom, signed and written.
pub fn phantom(tag: &str) -> Written {
    write_signed(
        &BundleBuilder::phantom(KEY_ID),
        TestSigner::generate(KEY_ID),
        tag,
    )
}

/// Approximate equality for f64.
pub fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}
