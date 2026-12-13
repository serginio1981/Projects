//! OTA manifest (`ota-manifest.schema.json`, `specs/signed-documents.md`, section 7).

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use super::{KeyUsage, Sha256Hex, SignedDocument};
use crate::common::Channel;
use crate::error::{check, ContractError, Validate, MAX_SAFE_INTEGER};
use crate::ids::{CanonicalUuid, Semver, TargetTriple};
use crate::serde_util::{nullable, ConstU32};
use crate::time::Timestamp;

str_enum! {
    /// Software component an OTA release replaces.
    pub enum OtaComponent {
        StarkpelEdge => "starkpel-edge",
    }
}

/// One file of a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OtaArtifact {
    /// File name, unique within the manifest.
    pub name: String,
    /// Download URL (`https://`; `http://` only with the local development setting).
    pub url: String,
    /// Size in bytes (at least 1).
    pub size_bytes: u64,
    /// SHA-256 of the file.
    pub sha256: Sha256Hex,
}

fn is_artifact_name(s: &str) -> bool {
    check::pattern(
        s,
        |b| b.is_ascii_alphanumeric(),
        |b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'),
        127,
    )
}

fn is_artifact_url(s: &str) -> bool {
    let rest = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"));
    s.len() <= 2048
        && rest.is_some_and(|r| !r.is_empty() && r.bytes().all(|b| (b'!'..=b'~').contains(&b)))
}

impl Validate for OtaArtifact {
    fn validate(&self) -> Result<(), ContractError> {
        check::ensure(
            is_artifact_name(&self.name),
            "name",
            "1 to 128 characters of [A-Za-z0-9._-], starting with a letter or digit",
        )?;
        check::ensure(
            is_artifact_url(&self.url),
            "url",
            "http(s) URL of printable ASCII without spaces, at most 2048 characters",
        )?;
        check::int_range("size_bytes", self.size_bytes, 1, MAX_SAFE_INTEGER)
    }
}

/// Describes a software release for the table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OtaManifest {
    /// Format version (always 1).
    pub ota_format: ConstU32<1>,
    /// Identifier of the published release.
    pub release_id: CanonicalUuid,
    /// Component the release replaces.
    pub component: OtaComponent,
    /// Release channel.
    pub channel: Channel,
    /// Version of the release.
    pub version: Semver,
    /// Compilation target of the artifacts.
    pub target: TargetTriple,
    /// Files to download (1 to 16).
    pub artifacts: Vec<OtaArtifact>,
    /// Oldest installed version from which the release may be applied.
    #[serde(deserialize_with = "nullable")]
    pub min_current_version: Option<Semver>,
    /// When false, `version` must be greater than the installed one.
    pub allow_downgrade: bool,
    /// When the manifest was issued.
    pub issued_at: Timestamp,
    /// Instant from which the update must no longer be started.
    pub not_after: Timestamp,
}

impl SignedDocument for OtaManifest {
    const USAGE: KeyUsage = KeyUsage::Ota;
    const FORMAT_MEMBER: &'static str = "ota_format";
}

impl Validate for OtaManifest {
    fn validate(&self) -> Result<(), ContractError> {
        check::min_items("artifacts", self.artifacts.len(), 1)?;
        check::max_items("artifacts", self.artifacts.len(), 16)?;
        check::each("artifacts", &self.artifacts)
    }
}

str_enum! {
    /// Codes with which `start_ota` is rejected by the checks on the manifest itself.
    ///
    /// `session_active` and `busy` depend on runtime state and are decided by the agent.
    pub enum OtaRejection {
        PayloadInvalid => "payload_invalid",
        WrongComponent => "wrong_component",
        WrongTarget => "wrong_target",
        ManifestExpired => "manifest_expired",
        DowngradeNotAllowed => "downgrade_not_allowed",
        VersionTooOld => "version_too_old",
    }
}

/// What a table knows about itself when it evaluates an OTA manifest.
#[derive(Debug, Clone)]
pub struct OtaContext<'a> {
    /// Current wall-clock instant (injected).
    pub now: &'a Timestamp,
    /// Component running on this table.
    pub component: OtaComponent,
    /// Compilation target of this table.
    pub target: &'a TargetTriple,
    /// Installed version.
    pub installed_version: &'a Semver,
    /// Local development setting: accept `http://` artifact URLs. False in production.
    pub allow_http: bool,
}

impl OtaManifest {
    /// True when the update must no longer be started (`now >= not_after`).
    #[must_use]
    pub fn is_expired_at(&self, now: &Timestamp) -> bool {
        now >= &self.not_after
    }

    /// Context checks of section 7, in contract order; the first failure gives the code.
    pub fn check_applicable(&self, ctx: &OtaContext<'_>) -> Result<(), OtaRejection> {
        if !ctx.allow_http
            && self
                .artifacts
                .iter()
                .any(|a| !a.url.starts_with("https://"))
        {
            return Err(OtaRejection::PayloadInvalid);
        }
        let names_unique = self
            .artifacts
            .iter()
            .enumerate()
            .all(|(i, a)| self.artifacts[..i].iter().all(|b| b.name != a.name));
        if !names_unique {
            return Err(OtaRejection::PayloadInvalid);
        }
        if self.component != ctx.component {
            return Err(OtaRejection::WrongComponent);
        }
        if &self.target != ctx.target {
            return Err(OtaRejection::WrongTarget);
        }
        if self.is_expired_at(ctx.now) {
            return Err(OtaRejection::ManifestExpired);
        }
        if !self.allow_downgrade
            && self.version.precedence(ctx.installed_version) != Ordering::Greater
        {
            return Err(OtaRejection::DowngradeNotAllowed);
        }
        if let Some(min) = &self.min_current_version {
            if ctx.installed_version.precedence(min) == Ordering::Less {
                return Err(OtaRejection::VersionTooOld);
            }
        }
        Ok(())
    }
}
