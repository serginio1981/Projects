//! Software update (OTA): admission, state machine and simulated installer
//! (`specs/mqtt-topics.md`, section 10; `specs/signed-documents.md`, section 7).
//!
//! ```text
//! idle -> downloading -> verifying -> staged -> applying -> confirming -> idle
//!              |              |                     |             |
//!              v              v                     v             v
//!            failed         failed             rolled_back   rolled_back
//! ```
//!
//! The state and the command that started the update are persisted after every transition, so
//! a restart resolves an interrupted update: before `staged` it ends in `failed` (the running
//! version was never replaced), in `applying` it is rolled back (`rolled_back`), and in
//! `confirming` the health check decides between commit (`idle`) and rollback.
//!
//! The real A/B partition mechanism is out of scope: [`Installer`] is the interface and
//! [`SimInstaller`] a simulated implementation.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use starkpel_core::common::Channel;
use starkpel_core::crypto::{
    open_signed, KeyRing, OtaContext, OtaManifest, SignedDocError, SignedEnvelope, Verified,
};
use starkpel_core::ids::{CanonicalUuid, Semver};
use starkpel_core::mqtt::{detail_code, OtaState, ReportedSoftware};
use thiserror::Error;

use crate::persist::{self, PersistError};

/// Maximum length of `reported.software.ota_error`.
const MAX_OTA_ERROR_CHARS: usize = 200;

/// `start_ota` refused before `accepted`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{code}: {message}")]
pub struct OtaRejected {
    /// Contract code (`detail.code`).
    pub code: &'static str,
    /// Detail.
    pub message: String,
}

/// Why the machine could not do what was asked.
#[derive(Debug, Error)]
pub enum OtaError {
    /// The contract does not allow this transition (a bug in the caller).
    #[error("transition {from} -> {to} is not allowed")]
    Transition {
        /// Current state.
        from: OtaState,
        /// Requested state.
        to: OtaState,
    },
    /// The state could not be persisted.
    #[error(transparent)]
    Persist(#[from] PersistError),
}

/// The installer refused or failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct InstallError(pub String);

/// Installs a verified release. The real implementation would write the inactive A/B slot,
/// switch the boot slot and restart; that is out of scope.
pub trait Installer: Send + Sync {
    /// Version running now.
    fn installed_version(&self) -> Semver;
    /// Receives the verified artifacts and prepares the new version without activating it.
    fn stage(&self, manifest: &OtaManifest, artifacts: &[PathBuf]) -> Result<(), InstallError>;
    /// Activates the staged version.
    fn activate(&self) -> Result<(), InstallError>;
    /// Health check of the activated version.
    fn health_check(&self) -> Result<(), InstallError>;
    /// Makes the activated version permanent.
    fn commit(&self) -> Result<(), InstallError>;
    /// Returns to the previous version.
    fn rollback(&self) -> Result<(), InstallError>;
}

/// What [`OtaMachine::recover`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovery {
    /// No update was in progress.
    Nothing,
    /// The interrupted update ended.
    Finished(OtaFinal),
    /// The update is `staged`: call [`OtaMachine::install`] once no session is active.
    ResumeInstall,
}

/// End of an update, for the terminal command response and the `ota_failed` alarm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OtaFinal {
    /// New version confirmed (`idle`).
    Succeeded {
        /// Installed version.
        version: Semver,
    },
    /// Aborted before applying (`failed`).
    Failed {
        /// Contract code.
        code: &'static str,
        /// Detail.
        message: String,
    },
    /// Applied and reverted (`rolled_back`).
    RolledBack {
        /// Detail.
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct OtaRecord {
    state: OtaState,
    cmd_id: Option<CanonicalUuid>,
    target_version: Option<Semver>,
    error: Option<String>,
}

impl Default for OtaRecord {
    fn default() -> Self {
        Self {
            state: OtaState::Idle,
            cmd_id: None,
            target_version: None,
            error: None,
        }
    }
}

/// Persistent OTA state machine.
#[derive(Debug)]
pub struct OtaMachine {
    path: Option<PathBuf>,
    record: OtaRecord,
}

impl OtaMachine {
    /// Opens `dir/state.json` (state `idle` when absent).
    pub fn open(dir: &Path) -> Result<Self, PersistError> {
        persist::ensure_dir(dir)?;
        let path = dir.join("state.json");
        let record = persist::load_json(&path)?.unwrap_or_default();
        Ok(Self {
            path: Some(path),
            record,
        })
    }

    /// A machine without persistence.
    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            path: None,
            record: OtaRecord::default(),
        }
    }

    /// Current state.
    #[must_use]
    pub fn state(&self) -> OtaState {
        self.record.state
    }

    /// Command that started the current or last update.
    #[must_use]
    pub fn cmd_id(&self) -> Option<CanonicalUuid> {
        self.record.cmd_id
    }

    /// An update is in progress.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        !matches!(
            self.record.state,
            OtaState::Idle | OtaState::Failed | OtaState::RolledBack
        )
    }

    /// `reported.software`.
    #[must_use]
    pub fn reported(&self, channel: Channel, installed: Semver) -> ReportedSoftware {
        ReportedSoftware {
            channel,
            version: installed,
            ota_state: self.record.state,
            ota_target_version: self.record.target_version.clone(),
            ota_error: self.record.error.clone(),
        }
    }

    /// Checks before `accepted`, in contract order: signature (key usage `ota`), manifest
    /// checks of section 7, active session, another update in progress.
    pub fn admit(
        &self,
        envelope: &SignedEnvelope,
        ring: &KeyRing,
        ctx: &OtaContext<'_>,
        session_active: bool,
    ) -> Result<Verified<OtaManifest>, OtaRejected> {
        let verified = open_signed::<OtaManifest>(envelope, ring).map_err(signed_rejection)?;
        verified
            .document
            .check_applicable(ctx)
            .map_err(|code| OtaRejected {
                code: code.as_str(),
                message: format!("manifest not applicable: {code}"),
            })?;
        if session_active {
            return Err(OtaRejected {
                code: detail_code::SESSION_ACTIVE,
                message: "a rehearsal session is active".to_owned(),
            });
        }
        if self.is_busy() {
            return Err(OtaRejected {
                code: detail_code::BUSY,
                message: format!("another update is in progress ({})", self.record.state),
            });
        }
        Ok(verified)
    }

    /// `accepted`: enters `downloading` for `version`.
    pub fn begin(&mut self, cmd_id: CanonicalUuid, version: Semver) -> Result<(), OtaError> {
        self.check(OtaState::Downloading)?;
        self.record = OtaRecord {
            state: OtaState::Downloading,
            cmd_id: Some(cmd_id),
            target_version: Some(version),
            error: None,
        };
        self.save()
    }

    /// Moves to `next` (checked against the contract transitions).
    pub fn advance(&mut self, next: OtaState) -> Result<(), OtaError> {
        self.check(next)?;
        self.record.state = next;
        if next == OtaState::Idle {
            self.record.target_version = None;
        }
        self.save()
    }

    /// Ends in `failed` (only from `downloading` or `verifying`).
    pub fn fail(&mut self, code: &'static str, message: &str) -> Result<OtaFinal, OtaError> {
        self.check(OtaState::Failed)?;
        self.record.state = OtaState::Failed;
        self.record.error = Some(clip(&format!("{code}: {message}")));
        self.save()?;
        Ok(OtaFinal::Failed {
            code,
            message: message.to_owned(),
        })
    }

    /// Ends in `rolled_back` after asking the installer to revert.
    fn roll_back(&mut self, installer: &dyn Installer, why: &str) -> Result<OtaFinal, OtaError> {
        self.check(OtaState::RolledBack)?;
        let message = match installer.rollback() {
            Ok(()) => why.to_owned(),
            Err(e) => format!("{why}; rollback reported: {e}"),
        };
        self.record.state = OtaState::RolledBack;
        self.record.error = Some(clip(&format!("{}: {message}", detail_code::ROLLED_BACK)));
        self.save()?;
        Ok(OtaFinal::RolledBack { message })
    }

    /// From `staged`: activate, confirm with the health check, commit or roll back. The
    /// caller makes sure no rehearsal session is active before calling.
    pub fn install(&mut self, installer: &dyn Installer) -> Result<OtaFinal, OtaError> {
        self.advance(OtaState::Applying)?;
        if let Err(e) = installer.activate() {
            return self.roll_back(installer, &format!("activation failed: {e}"));
        }
        self.advance(OtaState::Confirming)?;
        self.confirm(installer)
    }

    fn confirm(&mut self, installer: &dyn Installer) -> Result<OtaFinal, OtaError> {
        if let Err(e) = installer.health_check() {
            return self.roll_back(installer, &format!("health check failed: {e}"));
        }
        if let Err(e) = installer.commit() {
            return self.roll_back(installer, &format!("commit failed: {e}"));
        }
        self.advance(OtaState::Idle)?;
        self.record.error = None;
        self.save()?;
        Ok(OtaFinal::Succeeded {
            version: installer.installed_version(),
        })
    }

    /// Resolves an update interrupted by a restart.
    pub fn recover(&mut self, installer: &dyn Installer) -> Result<Recovery, OtaError> {
        match self.record.state {
            OtaState::Idle | OtaState::Failed | OtaState::RolledBack => Ok(Recovery::Nothing),
            OtaState::Downloading | OtaState::Verifying => self
                .fail(
                    detail_code::INTERNAL_ERROR,
                    "agent restarted before the update was verified",
                )
                .map(Recovery::Finished),
            // `staged -> failed` is not a contract transition. The installer still holds the
            // verified release (a real A/B slot survives a restart); the update continues
            // with `install`, and an installer that lost it fails activation, which ends
            // in `rolled_back` through a contract transition.
            OtaState::Staged => Ok(Recovery::ResumeInstall),
            OtaState::Applying => self
                .roll_back(installer, "agent restarted while applying the update")
                .map(Recovery::Finished),
            OtaState::Confirming => self.confirm(installer).map(Recovery::Finished),
        }
    }

    fn check(&self, next: OtaState) -> Result<(), OtaError> {
        if self.record.state.can_transition_to(next) {
            Ok(())
        } else {
            Err(OtaError::Transition {
                from: self.record.state,
                to: next,
            })
        }
    }

    fn save(&self) -> Result<(), OtaError> {
        if let Some(path) = &self.path {
            persist::save_json(path, &self.record)?;
        }
        Ok(())
    }
}

fn signed_rejection(error: SignedDocError) -> OtaRejected {
    let code = match error.code() {
        Some(code) => code.as_str(),
        None => detail_code::PAYLOAD_INVALID,
    };
    OtaRejected {
        code,
        message: error.to_string(),
    }
}

fn clip(text: &str) -> String {
    text.chars().take(MAX_OTA_ERROR_CHARS).collect()
}

/// A downloaded artifact does not match the signed manifest.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{code}: {message}")]
pub struct ArtifactMismatch {
    /// `hash_mismatch` or `download_failed`.
    pub code: &'static str,
    /// Detail.
    pub message: String,
}

/// Verifies size and SHA-256 of every artifact in `dir` (file name = artifact name) against the
/// signed manifest, streaming each file. Returns the paths in manifest order.
pub fn verify_artifacts(
    manifest: &OtaManifest,
    dir: &Path,
) -> Result<Vec<PathBuf>, ArtifactMismatch> {
    let mut paths = Vec::with_capacity(manifest.artifacts.len());
    for artifact in &manifest.artifacts {
        let path = artifact_path(dir, &artifact.name).ok_or_else(|| ArtifactMismatch {
            code: detail_code::DOWNLOAD_FAILED,
            message: format!("artifact name `{}` is not a plain file name", artifact.name),
        })?;
        let mut file = File::open(&path).map_err(|e| ArtifactMismatch {
            code: detail_code::DOWNLOAD_FAILED,
            message: format!("artifact `{}` missing: {e}", artifact.name),
        })?;
        let mut hasher = Sha256::new();
        let mut size = 0u64;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf).map_err(|e| ArtifactMismatch {
                code: detail_code::DOWNLOAD_FAILED,
                message: format!("artifact `{}` unreadable: {e}", artifact.name),
            })?;
            if n == 0 {
                break;
            }
            size += n as u64;
            hasher.update(&buf[..n]);
        }
        if size != artifact.size_bytes {
            return Err(ArtifactMismatch {
                code: detail_code::HASH_MISMATCH,
                message: format!(
                    "artifact `{}` has {size} bytes, manifest says {}",
                    artifact.name, artifact.size_bytes
                ),
            });
        }
        let digest: [u8; 32] = hasher.finalize().into();
        if digest != *artifact.sha256.as_bytes() {
            return Err(ArtifactMismatch {
                code: detail_code::HASH_MISMATCH,
                message: format!(
                    "artifact `{}` SHA-256 differs from the manifest",
                    artifact.name
                ),
            });
        }
        paths.push(path);
    }
    Ok(paths)
}

/// Where an artifact is downloaded: `dir/<name>`, only for plain file names (the manifest is
/// signed, but a name with separators must still never escape the directory).
#[must_use]
pub fn artifact_path(dir: &Path, name: &str) -> Option<PathBuf> {
    let plain = !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && !name.contains('\0');
    plain.then(|| dir.join(name))
}

/// Simulated installer: keeps the installed version in memory and can be told to fail.
#[derive(Debug)]
pub struct SimInstaller {
    inner: Mutex<SimInstallerState>,
}

#[derive(Debug, Clone)]
struct SimInstallerState {
    installed: Semver,
    staged: Option<Semver>,
    activated: Option<Semver>,
    fail_health: bool,
    rollbacks: u32,
}

impl SimInstaller {
    /// Installer reporting `installed`.
    #[must_use]
    pub fn new(installed: Semver) -> Self {
        Self {
            inner: Mutex::new(SimInstallerState {
                installed,
                staged: None,
                activated: None,
                fail_health: false,
                rollbacks: 0,
            }),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut SimInstallerState) -> R) -> R {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut guard)
    }

    /// Makes the next health checks fail.
    pub fn fail_health_check(&self, fail: bool) {
        self.with(|s| s.fail_health = fail);
    }

    /// Simulates the activation that happened before a restart (for recovery tests).
    pub fn simulate_activated(&self, version: Semver) {
        self.with(|s| {
            s.activated = Some(version.clone());
            s.staged = Some(version);
        });
    }

    /// Number of rollbacks performed.
    #[must_use]
    pub fn rollbacks(&self) -> u32 {
        self.with(|s| s.rollbacks)
    }
}

impl Installer for SimInstaller {
    fn installed_version(&self) -> Semver {
        self.with(|s| s.installed.clone())
    }

    fn stage(&self, manifest: &OtaManifest, artifacts: &[PathBuf]) -> Result<(), InstallError> {
        if artifacts.len() != manifest.artifacts.len() {
            return Err(InstallError(
                "artifact count differs from the manifest".into(),
            ));
        }
        self.with(|s| s.staged = Some(manifest.version.clone()));
        Ok(())
    }

    fn activate(&self) -> Result<(), InstallError> {
        self.with(|s| match s.staged.clone() {
            Some(version) => {
                s.activated = Some(version);
                Ok(())
            }
            None => Err(InstallError("nothing staged".into())),
        })
    }

    fn health_check(&self) -> Result<(), InstallError> {
        self.with(|s| {
            if s.fail_health {
                Err(InstallError("simulated health check failure".into()))
            } else if s.activated.is_none() {
                Err(InstallError("no activated version".into()))
            } else {
                Ok(())
            }
        })
    }

    fn commit(&self) -> Result<(), InstallError> {
        self.with(|s| match s.activated.take() {
            Some(version) => {
                s.installed = version;
                s.staged = None;
                Ok(())
            }
            None => Err(InstallError("no activated version".into())),
        })
    }

    fn rollback(&self) -> Result<(), InstallError> {
        self.with(|s| {
            s.activated = None;
            s.staged = None;
            s.rollbacks += 1;
        });
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::persist::test_dir::TestDir;
    use crate::tickets::tests::{seal, ticket_ring};
    use serde_json::json;
    use starkpel_core::crypto::{OtaComponent, Sha256Hex};
    use starkpel_core::ids::TargetTriple;
    use starkpel_core::time::Timestamp;
    use starkpel_scene::test_support::TestSigner;

    pub(crate) const TARGET: &str = "x86_64-unknown-linux-gnu";

    pub(crate) fn manifest_doc(version: &str, artifact: &[u8], url: &str) -> serde_json::Value {
        json!({
            "ota_format": 1,
            "release_id": "5d1c3f6e-9a8b-4c2d-8e7f-0a1b2c3d4e5f",
            "component": "starkpel-edge",
            "channel": "stable",
            "version": version,
            "target": TARGET,
            "artifacts": [{
                "name": "starkpel-edge.bin",
                "url": url,
                "size_bytes": artifact.len(),
                "sha256": Sha256Hex::of(artifact).to_hex()
            }],
            "min_current_version": null,
            "allow_downgrade": false,
            "issued_at": "2026-03-01T00:00:00Z",
            "not_after": "2026-04-01T00:00:00Z"
        })
    }

    fn v(text: &str) -> Semver {
        Semver::parse(text).unwrap()
    }

    struct Fixture {
        signer: TestSigner,
        ring: KeyRing,
        now: Timestamp,
        target: TargetTriple,
        installed: Semver,
    }

    impl Fixture {
        fn new() -> Self {
            let signer = TestSigner::generate("ota-key-1");
            let ring = ticket_ring(&signer);
            Self {
                signer,
                ring,
                now: Timestamp::parse("2026-03-02T10:00:00Z").unwrap(),
                target: TargetTriple::new(TARGET).unwrap(),
                installed: v("0.1.0"),
            }
        }

        fn ctx(&self) -> OtaContext<'_> {
            OtaContext {
                now: &self.now,
                component: OtaComponent::StarkpelEdge,
                target: &self.target,
                installed_version: &self.installed,
                allow_http: false,
            }
        }
    }

    const BIN: &[u8] = b"simulated release binary";
    const URL: &str = "https://updates.invalid/starkpel-edge.bin";

    #[test]
    fn happy_path_reaches_idle_with_new_version() {
        let fx = Fixture::new();
        let dir = TestDir::new("ota-ok");
        let env = seal(&fx.signer, &manifest_doc("0.2.0", BIN, URL));
        let installer = SimInstaller::new(fx.installed.clone());
        let mut machine = OtaMachine::open(&dir.path().join("ota")).unwrap();
        let verified = machine.admit(&env, &fx.ring, &fx.ctx(), false).unwrap();
        let cmd = CanonicalUuid::random();
        machine
            .begin(cmd, verified.document.version.clone())
            .unwrap();
        assert!(machine.is_busy());
        // "Download".
        let dl = dir.path().join("dl");
        std::fs::create_dir_all(&dl).unwrap();
        std::fs::write(dl.join("starkpel-edge.bin"), BIN).unwrap();
        machine.advance(OtaState::Verifying).unwrap();
        let paths = verify_artifacts(&verified.document, &dl).unwrap();
        installer.stage(&verified.document, &paths).unwrap();
        machine.advance(OtaState::Staged).unwrap();
        let result = machine.install(&installer).unwrap();
        assert_eq!(
            result,
            OtaFinal::Succeeded {
                version: v("0.2.0")
            }
        );
        assert_eq!(machine.state(), OtaState::Idle);
        let reported = machine.reported(Channel::Stable, installer.installed_version());
        assert_eq!(reported.version, v("0.2.0"));
        assert!(reported.ota_error.is_none());
        assert!(reported.ota_target_version.is_none());
        assert_eq!(machine.cmd_id(), Some(cmd));
    }

    #[test]
    fn invalid_signature_and_unknown_key_are_rejected_before_accepting() {
        let fx = Fixture::new();
        let machine = OtaMachine::in_memory();
        let mut env = seal(&fx.signer, &manifest_doc("0.2.0", BIN, URL));
        let other = serde_json::to_vec(&manifest_doc("9.9.9", BIN, URL)).unwrap();
        env.payload = starkpel_core::crypto::base64url_encode(&other);
        let err = machine.admit(&env, &fx.ring, &fx.ctx(), false).unwrap_err();
        assert_eq!(err.code, detail_code::SIGNATURE_INVALID);

        let stranger = TestSigner::generate("ota-key-9");
        let env = seal(&stranger, &manifest_doc("0.2.0", BIN, URL));
        let err = machine.admit(&env, &fx.ring, &fx.ctx(), false).unwrap_err();
        assert_eq!(err.code, detail_code::UNKNOWN_KEY);
        assert_eq!(machine.state(), OtaState::Idle);
    }

    #[test]
    fn manifest_checks_session_and_busy() {
        let fx = Fixture::new();
        let mut machine = OtaMachine::in_memory();
        let cases = [
            (
                manifest_doc("0.1.0", BIN, URL),
                detail_code::DOWNGRADE_NOT_ALLOWED,
            ),
            (
                manifest_doc("0.2.0", BIN, "http://updates.invalid/x.bin"),
                detail_code::PAYLOAD_INVALID,
            ),
            (
                {
                    let mut d = manifest_doc("0.2.0", BIN, URL);
                    d["target"] = json!("aarch64-unknown-linux-gnu");
                    d
                },
                detail_code::WRONG_TARGET,
            ),
            (
                {
                    let mut d = manifest_doc("0.2.0", BIN, URL);
                    d["not_after"] = json!("2026-03-02T10:00:00Z");
                    d
                },
                detail_code::MANIFEST_EXPIRED,
            ),
            (
                {
                    let mut d = manifest_doc("0.2.0", BIN, URL);
                    d["min_current_version"] = json!("0.1.5");
                    d
                },
                detail_code::VERSION_TOO_OLD,
            ),
        ];
        for (doc, code) in cases {
            let env = seal(&fx.signer, &doc);
            assert_eq!(
                machine
                    .admit(&env, &fx.ring, &fx.ctx(), false)
                    .unwrap_err()
                    .code,
                code
            );
        }
        let env = seal(&fx.signer, &manifest_doc("0.2.0", BIN, URL));
        assert_eq!(
            machine
                .admit(&env, &fx.ring, &fx.ctx(), true)
                .unwrap_err()
                .code,
            detail_code::SESSION_ACTIVE
        );
        machine.begin(CanonicalUuid::random(), v("0.2.0")).unwrap();
        assert_eq!(
            machine
                .admit(&env, &fx.ring, &fx.ctx(), false)
                .unwrap_err()
                .code,
            detail_code::BUSY
        );
    }

    #[test]
    fn hash_or_size_mismatch_fails_before_applying() {
        let fx = Fixture::new();
        let dir = TestDir::new("ota-hash");
        let env = seal(&fx.signer, &manifest_doc("0.2.0", BIN, URL));
        let mut machine = OtaMachine::in_memory();
        let verified = machine.admit(&env, &fx.ring, &fx.ctx(), false).unwrap();
        machine.begin(CanonicalUuid::random(), v("0.2.0")).unwrap();
        let mut tampered = BIN.to_vec();
        tampered[0] ^= 1;
        std::fs::write(dir.path().join("starkpel-edge.bin"), &tampered).unwrap();
        machine.advance(OtaState::Verifying).unwrap();
        let err = verify_artifacts(&verified.document, dir.path()).unwrap_err();
        assert_eq!(err.code, detail_code::HASH_MISMATCH);
        let result = machine.fail(err.code, &err.message).unwrap();
        assert!(
            matches!(result, OtaFinal::Failed { code, .. } if code == detail_code::HASH_MISMATCH)
        );
        assert_eq!(machine.state(), OtaState::Failed);
        assert!(machine
            .reported(Channel::Stable, v("0.1.0"))
            .ota_error
            .unwrap()
            .starts_with("hash_mismatch"));
        // Truncated file: size mismatch is also `hash_mismatch`.
        std::fs::write(dir.path().join("starkpel-edge.bin"), &BIN[..4]).unwrap();
        assert_eq!(
            verify_artifacts(&verified.document, dir.path())
                .unwrap_err()
                .code,
            detail_code::HASH_MISMATCH
        );
        // A new update may start after `failed`.
        machine.begin(CanonicalUuid::random(), v("0.2.0")).unwrap();
        assert_eq!(machine.state(), OtaState::Downloading);
    }

    #[test]
    fn restart_while_applying_ends_rolled_back() {
        let dir = TestDir::new("ota-restart");
        let installer = SimInstaller::new(v("0.1.0"));
        {
            let mut machine = OtaMachine::open(dir.path()).unwrap();
            machine.begin(CanonicalUuid::random(), v("0.2.0")).unwrap();
            machine.advance(OtaState::Verifying).unwrap();
            machine.advance(OtaState::Staged).unwrap();
            machine.advance(OtaState::Applying).unwrap();
            installer.simulate_activated(v("0.2.0"));
            // Power cut here.
        }
        let mut machine = OtaMachine::open(dir.path()).unwrap();
        assert_eq!(machine.state(), OtaState::Applying);
        let result = machine.recover(&installer).unwrap();
        assert!(matches!(
            result,
            Recovery::Finished(OtaFinal::RolledBack { .. })
        ));
        assert_eq!(machine.state(), OtaState::RolledBack);
        assert_eq!(installer.rollbacks(), 1);
        assert_eq!(installer.installed_version(), v("0.1.0"));
        // Persisted.
        let machine = OtaMachine::open(dir.path()).unwrap();
        assert_eq!(machine.state(), OtaState::RolledBack);
    }

    #[test]
    fn restart_in_other_states() {
        let installer = SimInstaller::new(v("0.1.0"));
        // Downloading -> failed.
        let mut m = OtaMachine::in_memory();
        m.begin(CanonicalUuid::random(), v("0.2.0")).unwrap();
        assert!(matches!(
            m.recover(&installer).unwrap(),
            Recovery::Finished(OtaFinal::Failed { .. })
        ));
        // Staged: resumes; an installer that lost the staged release rolls back.
        let mut m = OtaMachine::in_memory();
        m.begin(CanonicalUuid::random(), v("0.2.0")).unwrap();
        m.advance(OtaState::Verifying).unwrap();
        m.advance(OtaState::Staged).unwrap();
        assert_eq!(m.recover(&installer).unwrap(), Recovery::ResumeInstall);
        let fresh = SimInstaller::new(v("0.1.0"));
        assert!(matches!(
            m.install(&fresh).unwrap(),
            OtaFinal::RolledBack { .. }
        ));
        // Confirming with a healthy new version -> idle (committed).
        let mut m = OtaMachine::in_memory();
        m.begin(CanonicalUuid::random(), v("0.2.0")).unwrap();
        for s in [
            OtaState::Verifying,
            OtaState::Staged,
            OtaState::Applying,
            OtaState::Confirming,
        ] {
            m.advance(s).unwrap();
        }
        installer.simulate_activated(v("0.2.0"));
        assert_eq!(
            m.recover(&installer).unwrap(),
            Recovery::Finished(OtaFinal::Succeeded {
                version: v("0.2.0")
            })
        );
        // Idle: nothing to do.
        assert_eq!(m.recover(&installer).unwrap(), Recovery::Nothing);
    }

    #[test]
    fn failed_health_check_rolls_back() {
        let installer = SimInstaller::new(v("0.1.0"));
        installer.fail_health_check(true);
        let mut m = OtaMachine::in_memory();
        m.begin(CanonicalUuid::random(), v("0.2.0")).unwrap();
        m.advance(OtaState::Verifying).unwrap();
        m.advance(OtaState::Staged).unwrap();
        installer.simulate_activated(v("0.2.0"));
        assert!(matches!(
            m.install(&installer).unwrap(),
            OtaFinal::RolledBack { .. }
        ));
        assert_eq!(installer.installed_version(), v("0.1.0"));
        // Illegal transitions are refused.
        assert!(matches!(
            m.advance(OtaState::Applying),
            Err(OtaError::Transition { .. })
        ));
    }

    #[test]
    fn artifact_names_never_escape() {
        let dir = Path::new("/tmp/x");
        assert!(artifact_path(dir, "../etc/passwd").is_none());
        assert!(artifact_path(dir, "..").is_none());
        assert!(artifact_path(dir, "a\\b").is_none());
        assert_eq!(artifact_path(dir, "edge.bin"), Some(dir.join("edge.bin")));
    }
}
