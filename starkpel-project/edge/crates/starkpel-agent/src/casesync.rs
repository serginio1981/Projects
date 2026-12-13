//! Case synchronisation: download of desired case bundles over HTTP(S), offline verification
//! with `starkpel-scene` (hash and signature) before anything enters the case store, resume
//! after a cut, and removal of cases that are no longer desired.
//!
//! Routes (proposal of `docs/09-nube.md`, configurable base URL; the control plane is not part
//! of this crate):
//!
//! ```text
//! GET {base}/device/bundles/{manifest_sha256}/manifest.json
//! GET {base}/device/bundles/{manifest_sha256}/manifest.sig
//! GET {base}/device/bundles/{manifest_sha256}/blobs/{name}.bin
//! ```
//!
//! Files are downloaded to `downloads/{manifest_sha256}/`. A partial blob is resumed with an
//! HTTP `Range` request on the next pass. The bundle is verified twice: with only
//! `manifest.json` and `manifest.sig` (steps 1 to 7 of `specs/case-bundle.md`, section 6, so an
//! unsigned or unexpected manifest never causes blob downloads), and complete (all steps) before
//! [`CaseStore::add`]. A bundle that fails verification is deleted and reported `failed`; a
//! network failure keeps the partial files for the next pass.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use starkpel_core::common::CaseRef;
use starkpel_core::crypto::Sha256Hex;
use starkpel_core::mqtt::{CaseSync, CaseSyncError, SyncState};
use starkpel_scene::{load_bundle, CaseStore, LoadPolicy, StoreError};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use crate::config::{HttpConfig, TrustStore};
use crate::persist;

/// Largest `manifest.json` downloaded (the loader has its own, stricter, limits).
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;

/// A failed case, with the contract code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseFailure {
    /// `cases[].error`.
    pub code: CaseSyncError,
    /// Detail for the log and the alarm.
    pub message: String,
    /// The bundle was rejected by verification (alarm `case_verification_failed`).
    pub verification: bool,
}

impl CaseFailure {
    fn download(message: impl Into<String>) -> Self {
        Self {
            code: CaseSyncError::DownloadFailed,
            message: message.into(),
            verification: false,
        }
    }

    fn io(op: &str, e: &io::Error) -> Self {
        let code = if matches!(
            e.kind(),
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
        ) {
            CaseSyncError::StorageFull
        } else {
            CaseSyncError::DownloadFailed
        };
        Self {
            code,
            message: format!("{op}: {e}"),
            verification: false,
        }
    }

    fn store(e: &StoreError) -> Self {
        Self {
            code: e.code().unwrap_or(CaseSyncError::DownloadFailed),
            message: e.to_string(),
            verification: matches!(e, StoreError::Rejected(_) | StoreError::Corrupt { .. }),
        }
    }
}

/// Progress and results of a synchronisation pass.
#[derive(Debug, Clone, PartialEq)]
pub enum CaseEvent {
    /// New state of a desired case.
    State(CaseSync),
    /// A case failed (also reported through `State`); for logs and alarms.
    Failed {
        /// The case.
        case: CaseRef,
        /// Why.
        failure: CaseFailure,
    },
    /// An undesired case is kept because a session uses it.
    Removing(CaseRef),
    /// An undesired case was deleted.
    Removed(Sha256Hex),
}

/// Totals of a pass (`sync_cases` result).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PassSummary {
    /// Desired cases in the store at the end.
    pub synced: u32,
    /// Desired cases that failed.
    pub failed: u32,
    /// Code of the first failure, if any.
    pub first_error: Option<CaseSyncError>,
}

/// Downloads, verifies, stores and removes cases.
#[derive(Debug)]
pub struct CaseSyncer {
    http: reqwest::Client,
    config: HttpConfig,
    store_dir: PathBuf,
    downloads_dir: PathBuf,
    trust: TrustStore,
}

impl CaseSyncer {
    /// A syncer storing cases under `cases_dir/store` and partial downloads under
    /// `cases_dir/downloads`.
    #[must_use]
    pub fn new(
        http: reqwest::Client,
        config: HttpConfig,
        cases_dir: &Path,
        trust: TrustStore,
    ) -> Self {
        Self {
            http,
            config,
            store_dir: cases_dir.join("store"),
            downloads_dir: cases_dir.join("downloads"),
            trust,
        }
    }

    /// Opens the case store with a fresh key ring (signed policy).
    pub fn open_store(&self) -> Result<CaseStore, CaseFailure> {
        let ring = self.trust.ring().map_err(|e| CaseFailure {
            code: CaseSyncError::UnknownKey,
            message: format!("trust store unusable: {e}"),
            verification: false,
        })?;
        CaseStore::open(&self.store_dir, ring, LoadPolicy::signed())
            .map_err(|e| CaseFailure::store(&e))
    }

    /// Bytes used by the store.
    #[must_use]
    pub fn store_bytes(&self) -> u64 {
        persist::dir_size(&self.store_dir)
    }

    /// One pass: removes undesired cases (except `in_use`), then makes every desired case
    /// present and verified. Events go to `events` as they happen.
    pub async fn run_pass(
        self: Arc<Self>,
        desired: Vec<CaseRef>,
        in_use: Option<CaseRef>,
        reverify: bool,
        events: mpsc::UnboundedSender<CaseEvent>,
    ) -> PassSummary {
        let wanted: BTreeSet<Sha256Hex> = desired.iter().map(|c| c.manifest_sha256).collect();
        let this = Arc::clone(&self);
        let in_use_sha = in_use.map(|c| c.manifest_sha256);
        let removal =
            tokio::task::spawn_blocking(move || this.remove_undesired(&wanted, in_use_sha))
                .await
                .unwrap_or_default();
        for (sha, removed) in removal {
            if removed {
                let _ = events.send(CaseEvent::Removed(sha));
            } else if let Some(case) = in_use.filter(|c| c.manifest_sha256 == sha) {
                let _ = events.send(CaseEvent::Removing(case));
            }
        }
        let mut summary = PassSummary::default();
        for case in desired {
            match Arc::clone(&self).sync_one(case, reverify, &events).await {
                Ok(()) => summary.synced += 1,
                Err(failure) => {
                    summary.failed += 1;
                    summary.first_error.get_or_insert(failure.code);
                    let _ = events.send(CaseEvent::State(state(
                        &case,
                        SyncState::Failed,
                        0,
                        None,
                        Some(failure.code),
                    )));
                    let _ = events.send(CaseEvent::Failed { case, failure });
                }
            }
        }
        summary
    }

    /// Deletes stored cases and partial downloads that are not wanted, except the one in use.
    /// Returns `(sha, removed)` for every undesired stored case.
    fn remove_undesired(
        &self,
        wanted: &BTreeSet<Sha256Hex>,
        in_use: Option<Sha256Hex>,
    ) -> Vec<(Sha256Hex, bool)> {
        let mut out = Vec::new();
        if let Ok(store) = self.open_store() {
            for sha in store.list().unwrap_or_default() {
                if wanted.contains(&sha) {
                    continue;
                }
                if Some(sha) == in_use {
                    out.push((sha, false));
                } else {
                    out.push((sha, store.remove(&sha).is_ok()));
                }
            }
        }
        if let Ok(entries) = std::fs::read_dir(&self.downloads_dir) {
            for entry in entries.flatten() {
                let keep = entry
                    .file_name()
                    .to_str()
                    .and_then(|n| Sha256Hex::parse(n).ok())
                    .is_some_and(|sha| wanted.contains(&sha));
                if !keep {
                    let _ = persist::remove_dir_if_exists(&entry.path());
                }
            }
        }
        out
    }

    /// Makes one desired case present and verified.
    async fn sync_one(
        self: Arc<Self>,
        case: CaseRef,
        reverify: bool,
        events: &mpsc::UnboundedSender<CaseEvent>,
    ) -> Result<(), CaseFailure> {
        let sha = case.manifest_sha256;
        // Already stored: done, or re-verified on request (a corrupt copy is deleted and
        // downloaded again).
        let this = Arc::clone(&self);
        let present = tokio::task::spawn_blocking(move || -> Result<bool, CaseFailure> {
            let store = this.open_store()?;
            if !store.contains(&sha) {
                return Ok(false);
            }
            if !reverify {
                return Ok(true);
            }
            match store.get(&sha) {
                Ok(_) => Ok(true),
                Err(_) => {
                    store.remove(&sha).map_err(|e| CaseFailure::store(&e))?;
                    Ok(false)
                }
            }
        })
        .await
        .map_err(|e| CaseFailure::download(format!("task failed: {e}")))??;
        if present {
            let _ = events.send(CaseEvent::State(state(
                &case,
                SyncState::Synced,
                0,
                None,
                None,
            )));
            return Ok(());
        }

        let staging = self.downloads_dir.join(sha.to_hex());
        let base = format!("device/bundles/{}", sha.to_hex());
        tokio::fs::create_dir_all(staging.join("blobs"))
            .await
            .map_err(|e| CaseFailure::io("create download directory", &e))?;
        let _ = events.send(CaseEvent::State(state(
            &case,
            SyncState::Downloading,
            0,
            None,
            None,
        )));

        let manifest_path = staging.join("manifest.json");
        self.fetch(
            &format!("{base}/manifest.json"),
            &manifest_path,
            None,
            MAX_MANIFEST_BYTES,
        )
        .await?;
        self.fetch(
            &format!("{base}/manifest.sig"),
            &staging.join("manifest.sig"),
            Some(64),
            64,
        )
        .await?;

        // Steps 1 to 7 before any blob: an unsigned or unexpected manifest stops here.
        let blobs = match self.verify(&staging, sha).await {
            Ok(()) => Vec::new(),
            Err(e) if e.step() >= 8 => read_blob_list(&manifest_path).await,
            Err(e) => return Err(self.reject(&staging, &e).await),
        };
        let total: u64 = blobs.iter().map(|b| b.1).sum();
        let mut done = 0u64;
        for (name, length) in &blobs {
            let Some(path) = blob_path(&staging, name) else {
                // The verifier rejects such a manifest in step 7; never write outside.
                continue;
            };
            self.fetch(
                &format!("{base}/blobs/{name}.bin"),
                &path,
                Some(*length),
                *length,
            )
            .await?;
            done += length;
            let _ = events.send(CaseEvent::State(state(
                &case,
                SyncState::Downloading,
                done,
                Some(total),
                None,
            )));
        }

        let _ = events.send(CaseEvent::State(state(
            &case,
            SyncState::Verifying,
            done,
            Some(total),
            None,
        )));
        if let Err(e) = self.verify(&staging, sha).await {
            return Err(self.reject(&staging, &e).await);
        }
        let this = Arc::clone(&self);
        let source = staging.clone();
        tokio::task::spawn_blocking(move || -> Result<(), CaseFailure> {
            let store = this.open_store()?;
            store.add(&source).map_err(|e| CaseFailure::store(&e))?;
            Ok(())
        })
        .await
        .map_err(|e| CaseFailure::download(format!("task failed: {e}")))??;
        let _ = persist::remove_dir_if_exists(&staging);
        let _ = events.send(CaseEvent::State(state(
            &case,
            SyncState::Synced,
            done,
            Some(total),
            None,
        )));
        Ok(())
    }

    async fn verify(
        &self,
        staging: &Path,
        sha: Sha256Hex,
    ) -> Result<(), starkpel_scene::BundleError> {
        let ring = match self.trust.ring() {
            Ok(ring) => ring,
            Err(_) => starkpel_core::crypto::KeyRing::new(),
        };
        let dir = staging.to_path_buf();
        tokio::task::spawn_blocking(move || {
            load_bundle(&dir, &ring, &LoadPolicy::signed().expecting(sha)).map(|_| ())
        })
        .await
        .unwrap_or(Err(starkpel_scene::BundleError::ManifestMissing))
    }

    async fn reject(&self, staging: &Path, error: &starkpel_scene::BundleError) -> CaseFailure {
        let dir = staging.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || persist::remove_dir_if_exists(&dir)).await;
        CaseFailure {
            code: error.code(),
            message: error.to_string(),
            verification: true,
        }
    }

    /// Downloads `route` into `path`, resuming a partial file with `Range` when the expected
    /// length is known. Refuses bodies longer than `max`.
    async fn fetch(
        &self,
        route: &str,
        path: &Path,
        expected: Option<u64>,
        max: u64,
    ) -> Result<(), CaseFailure> {
        let url = self.config.url(route);
        let existing = tokio::fs::metadata(path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        if expected.is_some_and(|len| existing == len) {
            return Ok(());
        }
        let resume_from = match expected {
            Some(len) if existing > 0 && existing < len => existing,
            _ => 0,
        };
        let mut request = self.http.get(&url);
        if resume_from > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={resume_from}-"));
        }
        let mut response = request
            .send()
            .await
            .map_err(|e| CaseFailure::download(format!("GET {route}: {e}")))?;
        let status = response.status();
        let append = match status {
            reqwest::StatusCode::PARTIAL_CONTENT if resume_from > 0 => true,
            s if s.is_success() => false,
            s => return Err(CaseFailure::download(format!("GET {route}: HTTP {s}"))),
        };
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(path)
            .await
            .map_err(|e| CaseFailure::io("open download file", &e))?;
        let mut written = if append { resume_from } else { 0 };
        loop {
            let chunk = match response.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(e) => {
                    // Keep what arrived for the next pass: a `tokio::fs::File` write may still
                    // be in flight, so wait for it before returning (otherwise the next pass
                    // could read a stale length and resume from the wrong offset).
                    let _ = file.flush().await;
                    let _ = file.sync_all().await;
                    return Err(CaseFailure::download(format!("GET {route}: {e}")));
                }
            };
            written += chunk.len() as u64;
            if written > max {
                drop(file);
                let _ = tokio::fs::remove_file(path).await;
                return Err(CaseFailure {
                    code: CaseSyncError::HashMismatch,
                    message: format!("{route} is longer than {max} bytes"),
                    verification: true,
                });
            }
            file.write_all(&chunk)
                .await
                .map_err(|e| CaseFailure::io("write download file", &e))?;
        }
        file.flush()
            .await
            .map_err(|e| CaseFailure::io("flush download file", &e))?;
        file.sync_all()
            .await
            .map_err(|e| CaseFailure::io("sync download file", &e))?;
        Ok(())
    }
}

/// `(name, byte_length)` of every blob of a manifest (best effort: the verifier has the last
/// word on whether the manifest is valid).
async fn read_blob_list(manifest: &Path) -> Vec<(String, u64)> {
    let Ok(bytes) = tokio::fs::read(manifest).await else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Vec::new();
    };
    let Some(blobs) = value.get("blobs").and_then(|b| b.as_object()) else {
        return Vec::new();
    };
    blobs
        .iter()
        .filter_map(|(name, desc)| {
            let length = desc.get("byte_length")?.as_u64()?;
            Some((name.clone(), length))
        })
        .collect()
}

/// `staging/blobs/{name}.bin` for names of the contract pattern `^[a-z0-9][a-z0-9_.-]{0,63}$`
/// (no separators, so the path cannot escape the directory).
fn blob_path(staging: &Path, name: &str) -> Option<PathBuf> {
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let rest_ok = name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-'));
    (first_ok && rest_ok && name != "." && name != "..")
        .then(|| staging.join("blobs").join(format!("{name}.bin")))
}

fn state(
    case: &CaseRef,
    sync_state: SyncState,
    bytes_done: u64,
    bytes_total: Option<u64>,
    error: Option<CaseSyncError>,
) -> CaseSync {
    CaseSync {
        case_id: case.case_id,
        case_version: case.case_version,
        manifest_sha256: case.manifest_sha256,
        sync_state,
        bytes_done,
        bytes_total,
        error,
    }
}

/// Synchronisation state of every case, for `reported.cases`.
#[derive(Debug, Clone, Default)]
pub struct CaseBoard {
    states: BTreeMap<Sha256Hex, CaseSync>,
    removing: BTreeMap<Sha256Hex, CaseRef>,
}

impl CaseBoard {
    /// Applies an event of a pass.
    pub fn apply(&mut self, event: &CaseEvent) {
        match event {
            CaseEvent::State(s) => {
                self.states.insert(s.manifest_sha256, *s);
            }
            CaseEvent::Failed { .. } => {}
            CaseEvent::Removing(case) => {
                self.removing.insert(case.manifest_sha256, *case);
            }
            CaseEvent::Removed(sha) => {
                self.removing.remove(sha);
                self.states.remove(sha);
            }
        }
    }

    /// `reported.cases`: every desired case in desired order (`pending` until a pass reaches
    /// it), then the undesired ones kept for an active session (`removing`). At most 64.
    #[must_use]
    pub fn reported(&self, desired: &[CaseRef]) -> Vec<CaseSync> {
        let wanted: BTreeSet<Sha256Hex> = desired.iter().map(|c| c.manifest_sha256).collect();
        let mut out: Vec<CaseSync> = desired
            .iter()
            .map(|c| {
                self.states
                    .get(&c.manifest_sha256)
                    .cloned()
                    .unwrap_or_else(|| state(c, SyncState::Pending, 0, None, None))
            })
            .collect();
        out.extend(
            self.removing
                .values()
                .filter(|c| !wanted.contains(&c.manifest_sha256))
                .map(|c| state(c, SyncState::Removing, 0, None, None)),
        );
        out.truncate(64);
        out
    }

    /// Cases waiting for the end of a session before removal.
    #[must_use]
    pub fn has_removing(&self) -> bool {
        !self.removing.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use starkpel_core::ids::CaseId;

    #[test]
    fn blob_paths_follow_the_contract_pattern() {
        let dir = Path::new("/x");
        assert_eq!(
            blob_path(dir, "mesh.vertices"),
            Some(PathBuf::from("/x/blobs/mesh.vertices.bin"))
        );
        for bad in ["", "..", "../a", "a/b", "A", "-a", "a b", &"a".repeat(65)] {
            assert!(blob_path(dir, bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn board_reports_pending_states_and_removing() {
        let case = |v: u32, fill: u8| CaseRef {
            case_id: CaseId::parse("0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f").unwrap(),
            case_version: v,
            manifest_sha256: Sha256Hex::from_bytes([fill; 32]),
        };
        let mut board = CaseBoard::default();
        let (a, b, old) = (case(1, 1), case(2, 2), case(0x7fff_ffff, 3));
        board.apply(&CaseEvent::State(state(
            &b,
            SyncState::Synced,
            10,
            Some(10),
            None,
        )));
        board.apply(&CaseEvent::Removing(old));
        let reported = board.reported(&[a, b]);
        let states: Vec<SyncState> = reported.iter().map(|c| c.sync_state).collect();
        assert_eq!(
            states,
            vec![SyncState::Pending, SyncState::Synced, SyncState::Removing]
        );
        board.apply(&CaseEvent::Removed(old.manifest_sha256));
        assert_eq!(board.reported(&[a, b]).len(), 2);
        assert!(!board.has_removing());
    }
}
