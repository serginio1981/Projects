//! Content-addressed local case store (`specs/case-bundle.md`, section 6; UC-24, UC-21).
//!
//! Layout under the store root:
//!
//! ```text
//! cases/<manifest_sha256>/manifest.json, manifest.sig, blobs/<name>.bin
//! tmp/                      staging area; emptied when the store is opened
//! ```
//!
//! `add` verifies the source bundle, copies the verified manifest bytes and the listed files
//! into a fresh directory under `tmp/`, syncs it, verifies the copy again against the same
//! `manifest_sha256` and only then renames it into `cases/` (a rename within one file system
//! is atomic). An interrupted write can therefore leave debris only in `tmp/`, which the next
//! `open` removes. A case directory that exists but no longer verifies is replaced by `add`.
//!
//! The store assumes **one writer** (the runtime process). Opening the store while another
//! process is adding a case would remove that process's staging directory.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use starkpel_core::crypto::{KeyRing, Sha256Hex};
use starkpel_core::mqtt::CaseSyncError;
use thiserror::Error;

use crate::case::CaseData;
use crate::error::{BundleError, BundleFile};
use crate::fsutil;
use crate::loader::{load_bundle, LoadPolicy};

const CASES_DIR: &str = "cases";
const TMP_DIR: &str = "tmp";
const MANIFEST: &str = "manifest.json";
const SIGNATURE: &str = "manifest.sig";

static UNIQUE: AtomicU64 = AtomicU64::new(0);

/// Errors of the case store.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StoreError {
    /// The bundle offered to `add` does not load; nothing was stored.
    #[error("bundle rejected: {0}")]
    Rejected(#[source] BundleError),
    /// A stored case no longer verifies (damaged on disk).
    #[error("stored case {sha} is corrupt: {error}")]
    Corrupt {
        /// Its `manifest_sha256`.
        sha: Sha256Hex,
        /// What failed.
        #[source]
        error: BundleError,
    },
    /// No case with this `manifest_sha256`.
    #[error("no stored case {0}")]
    NotFound(Sha256Hex),
    /// An entry of the store is not a plain directory (for instance a symbolic link).
    #[error("store entry {0} is not a plain directory")]
    UnsafeEntry(String),
    /// A file system operation failed.
    #[error("store {op} failed: {kind}")]
    Io {
        /// What was being done.
        op: &'static str,
        /// Kind of the error.
        kind: io::ErrorKind,
    },
}

impl StoreError {
    /// The `case_sync_error` code that applies, if any: the code of the bundle error for a
    /// rejected or corrupt bundle, `storage_full` when the disk or quota is full. Other cases
    /// have no code in the contract and the runtime reports them as internal errors.
    #[must_use]
    pub fn code(&self) -> Option<CaseSyncError> {
        match self {
            StoreError::Rejected(e) | StoreError::Corrupt { error: e, .. } => Some(e.code()),
            StoreError::Io {
                kind: io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded,
                ..
            } => Some(CaseSyncError::StorageFull),
            _ => None,
        }
    }
}

fn io_err(op: &'static str) -> impl Fn(io::Error) -> StoreError {
    move |e| StoreError::Io { op, kind: e.kind() }
}

/// What `add` found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddStatus {
    /// The case was not stored; now it is.
    Added,
    /// The same case was already stored and verifies; nothing was written.
    AlreadyPresent,
    /// A stored copy that no longer verified was replaced.
    Replaced,
}

/// Result of `add`.
#[derive(Debug)]
pub struct AddOutcome {
    /// Key of the stored case.
    pub manifest_sha256: Sha256Hex,
    /// What happened.
    pub status: AddStatus,
    /// The case, as loaded from the stored copy.
    pub case: CaseData,
}

/// The local case store.
pub struct CaseStore {
    root: PathBuf,
    ring: KeyRing,
    policy: LoadPolicy,
}

impl std::fmt::Debug for CaseStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaseStore")
            .field("root", &self.root)
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

fn sync_dir(path: &Path) -> Result<(), StoreError> {
    File::open(path)
        .and_then(|d| d.sync_all())
        .map_err(io_err("sync directory"))
}

/// A plain directory: exists, is a directory and is not a symbolic link.
fn plain_dir(path: &Path) -> Result<bool, StoreError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(StoreError::UnsafeEntry(path.display().to_string())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_err("inspect entry")(e)),
    }
}

fn remove_entry(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn unique_name(tag: &str) -> String {
    let count = UNIQUE.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{tag}-{}-{count}-{nanos}", std::process::id())
}

impl CaseStore {
    /// Opens (creating if needed) a store at `root`. Cases are verified with `ring` and
    /// `policy` on every `add` and `get`; the store adds the expected `manifest_sha256` itself.
    /// Leftovers of interrupted writes in `tmp/` are removed.
    pub fn open(root: &Path, ring: KeyRing, policy: LoadPolicy) -> Result<Self, StoreError> {
        fs::create_dir_all(root.join(CASES_DIR)).map_err(io_err("create store"))?;
        fs::create_dir_all(root.join(TMP_DIR)).map_err(io_err("create store"))?;
        let root = fs::canonicalize(root).map_err(io_err("open store"))?;
        plain_dir(&root.join(CASES_DIR))?;
        plain_dir(&root.join(TMP_DIR))?;
        let store = Self { root, ring, policy };
        store.clean_tmp()?;
        Ok(store)
    }

    /// Store root (canonical).
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn clean_tmp(&self) -> Result<(), StoreError> {
        let tmp = self.root.join(TMP_DIR);
        for entry in fs::read_dir(&tmp).map_err(io_err("clean staging"))? {
            let entry = entry.map_err(io_err("clean staging"))?;
            remove_entry(&entry.path()).map_err(io_err("clean staging"))?;
        }
        Ok(())
    }

    fn case_dir(&self, sha: &Sha256Hex) -> PathBuf {
        self.root.join(CASES_DIR).join(sha.to_hex())
    }

    fn policy_for(&self, sha: Sha256Hex) -> LoadPolicy {
        self.policy.clone().expecting(sha)
    }

    /// Whether a case directory exists for `sha` (it is not verified).
    #[must_use]
    pub fn contains(&self, sha: &Sha256Hex) -> bool {
        matches!(plain_dir(&self.case_dir(sha)), Ok(true))
    }

    /// The stored keys, sorted. Entries whose name is not a `manifest_sha256` are ignored.
    pub fn list(&self) -> Result<Vec<Sha256Hex>, StoreError> {
        let mut out = Vec::new();
        for entry in fs::read_dir(self.root.join(CASES_DIR)).map_err(io_err("list cases"))? {
            let entry = entry.map_err(io_err("list cases"))?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let Ok(sha) = Sha256Hex::parse(&name) else {
                continue;
            };
            if entry.file_type().map_err(io_err("list cases"))?.is_dir() {
                out.push(sha);
            }
        }
        out.sort();
        Ok(out)
    }

    /// Loads and verifies a stored case.
    pub fn get(&self, sha: &Sha256Hex) -> Result<CaseData, StoreError> {
        let dir = self.case_dir(sha);
        if !plain_dir(&dir)? {
            return Err(StoreError::NotFound(*sha));
        }
        load_bundle(&dir, &self.ring, &self.policy_for(*sha))
            .map_err(|error| StoreError::Corrupt { sha: *sha, error })
    }

    /// Removes a stored case. Idempotent: `Ok(false)` if it was not there.
    pub fn remove(&self, sha: &Sha256Hex) -> Result<bool, StoreError> {
        let dir = self.case_dir(sha);
        match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(io_err("remove case")(e)),
            Ok(_) => {}
        }
        let doomed = self.root.join(TMP_DIR).join(unique_name("removed"));
        fs::rename(&dir, &doomed).map_err(io_err("remove case"))?;
        sync_dir(&self.root.join(CASES_DIR))?;
        remove_entry(&doomed).map_err(io_err("remove case"))?;
        Ok(true)
    }

    /// Verifies the bundle in `source` and stores it under its `manifest_sha256`.
    pub fn add(&self, source: &Path) -> Result<AddOutcome, StoreError> {
        let case = load_bundle(source, &self.ring, &self.policy).map_err(StoreError::Rejected)?;
        let sha = case.manifest_sha256();
        let target = self.case_dir(&sha);
        let mut status = AddStatus::Added;
        if fs::symlink_metadata(&target).is_ok() {
            let existing = if plain_dir(&target).unwrap_or(false) {
                load_bundle(&target, &self.ring, &self.policy_for(sha)).ok()
            } else {
                None
            };
            if let Some(stored) = existing {
                return Ok(AddOutcome {
                    manifest_sha256: sha,
                    status: AddStatus::AlreadyPresent,
                    case: stored,
                });
            }
            // Damaged copy: move it out of the way, then store a fresh one.
            let doomed = self.root.join(TMP_DIR).join(unique_name("damaged"));
            fs::rename(&target, &doomed).map_err(io_err("replace damaged case"))?;
            remove_entry(&doomed).map_err(io_err("replace damaged case"))?;
            status = AddStatus::Replaced;
        }

        let staging = self.root.join(TMP_DIR).join(unique_name("add"));
        let staged = self
            .stage(source, &case, &staging)
            .and_then(|()| self.commit_staged(&staging, &target, sha));
        match staged {
            Ok(copy) => Ok(AddOutcome {
                manifest_sha256: sha,
                status,
                case: copy,
            }),
            Err(e) => {
                // Best effort: the staging directory is also removed by the next `open`.
                let _ = fs::remove_dir_all(&staging);
                Err(e)
            }
        }
    }

    /// Verifies the staged copy (not the source: the copy is what `get` will serve, and a
    /// source file may change after it was verified) against `sha`, then renames it to
    /// `target`. A copy that does not verify is not committed.
    fn commit_staged(
        &self,
        staging: &Path,
        target: &Path,
        sha: Sha256Hex,
    ) -> Result<CaseData, StoreError> {
        let copy = load_bundle(staging, &self.ring, &self.policy_for(sha))
            .map_err(|error| StoreError::Corrupt { sha, error })?;
        fs::rename(staging, target).map_err(io_err("commit case"))?;
        sync_dir(&self.root.join(CASES_DIR))?;
        Ok(copy)
    }

    /// Writes the verified manifest bytes and copies the signature and listed blobs.
    fn stage(&self, source: &Path, case: &CaseData, staging: &Path) -> Result<(), StoreError> {
        let src = fsutil::canonical_root(source).map_err(StoreError::Rejected)?;
        fs::create_dir(staging).map_err(io_err("create staging"))?;
        fs::create_dir(staging.join("blobs")).map_err(io_err("create staging"))?;
        write_synced(&staging.join(MANIFEST), case.manifest_bytes())?;
        if let Some(mut sig) = fsutil::open_plain(&src, SIGNATURE, BundleFile::Signature)
            .map_err(StoreError::Rejected)?
        {
            let bytes = fsutil::read_exact_len(&mut sig.file, sig.len)
                .map_err(io_err("copy signature"))?
                .ok_or(StoreError::Io {
                    op: "copy signature",
                    kind: io::ErrorKind::UnexpectedEof,
                })?;
            write_synced(&staging.join(SIGNATURE), &bytes)?;
        }
        for (name, blob) in &case.manifest().blobs {
            let mut plain = fsutil::open_plain(&src, &blob.path, BundleFile::Blob(name.clone()))
                .map_err(StoreError::Rejected)?
                .ok_or_else(|| {
                    StoreError::Rejected(BundleError::BlobMissing { name: name.clone() })
                })?;
            let mut out = File::create(staging.join(&blob.path)).map_err(io_err("copy blob"))?;
            io::copy(&mut plain.file, &mut out).map_err(io_err("copy blob"))?;
            out.sync_all().map_err(io_err("copy blob"))?;
        }
        sync_dir(&staging.join("blobs"))?;
        sync_dir(staging)?;
        Ok(())
    }
}

fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let mut file = File::create(path).map_err(io_err("write file"))?;
    io::Write::write_all(&mut file, bytes).map_err(io_err("write file"))?;
    file.sync_all().map_err(io_err("write file"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{BundleBuilder, TempDir, TestSigner};

    #[test]
    fn a_staged_copy_that_does_not_verify_is_not_committed() {
        // The source verifies; the staged copy is damaged after staging (as if a source blob
        // had changed between its verification and its copy). The commit must refuse it.
        let source = TempDir::new("store-unit-src");
        let signer = TestSigner::generate("bundle-key-test");
        BundleBuilder::phantom("bundle-key-test")
            .write(source.path(), Some(&signer))
            .unwrap();
        let root = TempDir::new("store-unit-root");
        let store = CaseStore::open(root.path(), signer.key_ring(), LoadPolicy::signed()).unwrap();
        let case = load_bundle(source.path(), &store.ring, &store.policy).unwrap();
        let sha = case.manifest_sha256();
        let target = store.case_dir(&sha);

        let staging = store.root.join(TMP_DIR).join("unit-stage");
        store.stage(source.path(), &case, &staging).unwrap();
        let blob = staging.join("blobs/endo_indices.bin");
        let mut bytes = fs::read(&blob).unwrap();
        bytes[0] ^= 0x01;
        fs::write(&blob, bytes).unwrap();

        let err = store.commit_staged(&staging, &target, sha).unwrap_err();
        assert!(
            matches!(
                &err,
                StoreError::Corrupt {
                    error: BundleError::BlobHashMismatch { .. },
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(!target.exists(), "nothing was committed");
        assert!(store.list().unwrap().is_empty());

        // An intact staged copy is committed.
        let staging = store.root.join(TMP_DIR).join("unit-stage-2");
        store.stage(source.path(), &case, &staging).unwrap();
        store.commit_staged(&staging, &target, sha).unwrap();
        assert_eq!(store.list().unwrap(), vec![sha]);
    }
}
