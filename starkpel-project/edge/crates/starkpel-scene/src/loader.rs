//! Loading a case bundle: the nine verification steps of `specs/case-bundle.md`, section 6,
//! in order, stopping at the first that fails.
//!
//! | Step | Check | Errors |
//! |---|---|---|
//! | 1 | `manifest.json` exists, is a regular file, strict JSON, an object | `ManifestMissing`, `ManifestTooLarge`, `ManifestMalformed`, `UnsafeFile`, `Io` |
//! | 2 | `bundle_format` = 1 | `UnsupportedFormat` |
//! | 3 | `signing.key_id` is in the trust store with the `bundle` usage | `UnknownKey` |
//! | 4 | `manifest.sig` exists, has 64 bytes and verifies over the exact bytes | `SignatureMissing`, `SignatureLength`, `SignatureMismatch` |
//! | 5 | the manifest hash is the expected one, when one is expected | `ManifestHashMismatch` |
//! | 6 | schema | `UnsafeBlobPath`, `MissingDeidAttestation`, `ManifestSchema` |
//! | 7 | cross constraints of the manifest (group A) | `ManifestConstraint` |
//! | 8 | every blob exists, has `byte_length` bytes and its SHA-256 | `BlobMissing`, `BlobSizeMismatch`, `BlobHashMismatch`, `BlobTooLarge`, `BundleTooLarge`, `UnsafeFile` |
//! | 9 | content of the blobs (group B) | `NonFiniteValue`, `IndexOutOfRange`, `FixedNodesNotIncreasing`, `RepeatedTetrahedronNode`, `TetrahedronNotPositive`, `RepeatedTriangleVertex` |
//!
//! Before step 4 the only value of the manifest that is used is `signing.key_id`, to pick a
//! key of the local trust store. Under [`SignaturePolicy::AllowUnsigned`] steps 3 and 4 are
//! skipped and the case says so ([`crate::SignatureStatus::NotVerified`]).

use std::collections::BTreeMap;
use std::path::Path;

use glam::Vec3;
use starkpel_core::crypto::{KeyRing, KeyUsage, Sha256Hex, VerifyError};
use starkpel_core::ids::Slug;
use starkpel_core::manifest::{decode_manifest, signing_key_id, Blob, CaseManifest, ManifestError};
use starkpel_core::{strict_json, ContractError, Validate};

use crate::case::{
    CaseData, ContentError, SignatureStatus, SimRegionBlob, SimRegionData, SurfaceData,
};
use crate::error::{BundleError, BundleFile, UnsafeFileReason, UnsafePathReason};
use crate::fsutil;

/// Default limit on the size of `manifest.json`: 64 MiB. Provisional design value: a manifest
/// at the limits of the schema (256 polylines of 4096 points) needs some tens of MiB.
pub const DEFAULT_MAX_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;
/// Default limit on one blob: 1 GiB. Provisional design value.
pub const DEFAULT_MAX_BLOB_BYTES: u64 = 1024 * 1024 * 1024;
/// Default limit on all the blobs of a bundle: 4 GiB. Provisional design value.
pub const DEFAULT_MAX_BUNDLE_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// What to do about the signature of the manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SignaturePolicy {
    /// Steps 3 and 4 are mandatory (the default).
    #[default]
    Required,
    /// Development policy: steps 3 and 4 are skipped and the case is marked as not verified.
    /// It must be switched on explicitly in the runtime configuration.
    AllowUnsigned,
}

/// How a bundle is loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadPolicy {
    /// Signature policy.
    pub signature: SignaturePolicy,
    /// Step 5: the `manifest_sha256` the desired state or the ticket names, if any.
    pub expected_manifest_sha256: Option<Sha256Hex>,
    /// Largest `manifest.json` accepted, bytes.
    pub max_manifest_bytes: u64,
    /// Largest blob accepted, bytes.
    pub max_blob_bytes: u64,
    /// Largest sum of blob sizes accepted, bytes.
    pub max_bundle_bytes: u64,
}

impl Default for LoadPolicy {
    fn default() -> Self {
        Self {
            signature: SignaturePolicy::Required,
            expected_manifest_sha256: None,
            max_manifest_bytes: DEFAULT_MAX_MANIFEST_BYTES,
            max_blob_bytes: DEFAULT_MAX_BLOB_BYTES,
            max_bundle_bytes: DEFAULT_MAX_BUNDLE_BYTES,
        }
    }
}

impl LoadPolicy {
    /// Signature required, no expected hash, default limits.
    #[must_use]
    pub fn signed() -> Self {
        Self::default()
    }

    /// The development policy: steps 3 and 4 are skipped.
    #[must_use]
    pub fn allow_unsigned() -> Self {
        Self {
            signature: SignaturePolicy::AllowUnsigned,
            ..Self::default()
        }
    }

    /// The same policy with step 5 against `manifest_sha256`.
    #[must_use]
    pub fn expecting(mut self, manifest_sha256: Sha256Hex) -> Self {
        self.expected_manifest_sha256 = Some(manifest_sha256);
        self
    }
}

/// Why a blob path is unsafe, if it is. The schema pattern forbids all of these.
fn unsafe_path(path: &str) -> Option<UnsafePathReason> {
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if path.starts_with('/') || path.starts_with('\\') || drive {
        return Some(UnsafePathReason::Absolute);
    }
    if path.split(['/', '\\']).any(|c| c == "..") {
        return Some(UnsafePathReason::ParentComponent);
    }
    let odd_component = path.split('/').any(|c| c.is_empty() || c == ".");
    if odd_component || path.contains('\\') || path.chars().any(char::is_control) {
        return Some(UnsafePathReason::NotNormal);
    }
    None
}

/// Specific step-6 errors found on the parsed document before the typed decoding: unsafe blob
/// paths and a de-identified study without attestation.
fn precheck(document: &strict_json::Value) -> Result<(), BundleError> {
    if let Some(strict_json::Value::Object(blobs)) = document.get("blobs") {
        for (name, descriptor) in blobs {
            if let Some(path) = descriptor.get("path").and_then(strict_json::Value::as_str) {
                if let Some(reason) = unsafe_path(path) {
                    return Err(BundleError::UnsafeBlobPath {
                        name: name.clone(),
                        path: path.to_owned(),
                        reason,
                    });
                }
            }
        }
    }
    let kind = document
        .get("source")
        .and_then(|s| s.get("kind"))
        .and_then(strict_json::Value::as_str);
    let attestation = document.get("deid_attestation");
    if kind == Some("deidentified_study")
        && matches!(attestation, None | Some(strict_json::Value::Null))
    {
        return Err(BundleError::MissingDeidAttestation);
    }
    Ok(())
}

/// Steps 6 and 7 with the step that failed told apart, then the decoder of `starkpel-core`
/// as the reference: nothing it refuses is accepted here.
fn decode(document: &strict_json::Value, bytes: &[u8]) -> Result<CaseManifest, BundleError> {
    precheck(document)?;
    let manifest: CaseManifest = strict_json::from_value(document)
        .map_err(|e| BundleError::ManifestSchema(e.to_string()))?;
    manifest
        .validate()
        .map_err(|e| BundleError::ManifestSchema(e.to_string()))?;
    manifest
        .check_cross_constraints()
        .map_err(BundleError::ManifestConstraint)?;
    decode_manifest(bytes).map_err(|e| match e {
        ManifestError::Invalid(message) => BundleError::ManifestSchema(message),
        ManifestError::UnsupportedFormat(v) => BundleError::UnsupportedFormat(v),
    })?;
    Ok(manifest)
}

fn read_manifest(root: &Path, policy: &LoadPolicy) -> Result<Vec<u8>, BundleError> {
    let mut opened = fsutil::open_plain(root, "manifest.json", BundleFile::Manifest)?
        .ok_or(BundleError::ManifestMissing)?;
    if opened.len > policy.max_manifest_bytes {
        return Err(BundleError::ManifestTooLarge {
            size: opened.len,
            limit: policy.max_manifest_bytes,
        });
    }
    fsutil::read_exact_len(&mut opened.file, opened.len)
        .map_err(|e| BundleError::Io {
            file: BundleFile::Manifest,
            kind: e.kind(),
        })?
        .ok_or(BundleError::UnsafeFile {
            file: BundleFile::Manifest,
            reason: UnsafeFileReason::ChangedWhileOpening,
        })
}

/// Steps 3 and 4.
fn verify_signature(
    root: &Path,
    ring: &KeyRing,
    key_id: starkpel_core::ids::KeyId,
    manifest: &[u8],
) -> Result<SignatureStatus, BundleError> {
    if !ring.allows(&key_id, KeyUsage::Bundle) {
        return Err(BundleError::UnknownKey(key_id));
    }
    let mut opened = fsutil::open_plain(root, "manifest.sig", BundleFile::Signature)?
        .ok_or(BundleError::SignatureMissing)?;
    if opened.len != 64 {
        return Err(BundleError::SignatureLength(opened.len));
    }
    let signature = fsutil::read_exact_len(&mut opened.file, 64)
        .map_err(|e| BundleError::Io {
            file: BundleFile::Signature,
            kind: e.kind(),
        })?
        .ok_or(BundleError::UnsafeFile {
            file: BundleFile::Signature,
            reason: UnsafeFileReason::ChangedWhileOpening,
        })?;
    match ring.verify(&key_id, KeyUsage::Bundle, manifest, &signature) {
        Ok(()) => Ok(SignatureStatus::Verified { key_id }),
        Err(VerifyError::UnknownKey) => Err(BundleError::UnknownKey(key_id)),
        Err(VerifyError::SignatureInvalid) => Err(BundleError::SignatureMismatch),
    }
}

/// Step 8: sizes first (no file is read if a limit is exceeded), then each blob in name order.
fn read_blobs(
    root: &Path,
    manifest: &CaseManifest,
    policy: &LoadPolicy,
) -> Result<BTreeMap<Slug, Vec<u8>>, BundleError> {
    let mut total: u64 = 0;
    for (name, blob) in &manifest.blobs {
        if blob.byte_length > policy.max_blob_bytes {
            return Err(BundleError::BlobTooLarge {
                name: name.clone(),
                byte_length: blob.byte_length,
                limit: policy.max_blob_bytes,
            });
        }
        total = total.saturating_add(blob.byte_length);
    }
    if total > policy.max_bundle_bytes {
        return Err(BundleError::BundleTooLarge {
            total,
            limit: policy.max_bundle_bytes,
        });
    }
    let has_blobs_dir = fsutil::check_blobs_dir(root)?;
    let mut data = BTreeMap::new();
    for (name, blob) in &manifest.blobs {
        let file = BundleFile::Blob(name.clone());
        // Cross constraint 2 made `path` equal to this; it is derived again from the name
        // (a slug: no separator, cannot be `..`) rather than trusted.
        let relative = Blob::path_for(name);
        if relative != blob.path || unsafe_path(&relative).is_some() {
            return Err(BundleError::UnsafeBlobPath {
                name: name.to_string(),
                path: blob.path.clone(),
                reason: UnsafePathReason::NotNormal,
            });
        }
        let missing = || BundleError::BlobMissing { name: name.clone() };
        if !has_blobs_dir {
            return Err(missing());
        }
        let mut opened = fsutil::open_plain(root, &relative, file.clone())?.ok_or_else(missing)?;
        if opened.len != blob.byte_length {
            return Err(BundleError::BlobSizeMismatch {
                name: name.clone(),
                expected: blob.byte_length,
                actual: opened.len,
            });
        }
        let bytes = fsutil::read_exact_len(&mut opened.file, opened.len)
            .map_err(|e| BundleError::Io {
                file: file.clone(),
                kind: e.kind(),
            })?
            .ok_or(BundleError::UnsafeFile {
                file,
                reason: UnsafeFileReason::ChangedWhileOpening,
            })?;
        let actual = Sha256Hex::of(&bytes);
        if actual != blob.sha256 {
            return Err(BundleError::BlobHashMismatch {
                name: name.clone(),
                expected: blob.sha256,
                actual,
            });
        }
        data.insert(name.clone(), bytes);
    }
    Ok(data)
}

fn to_vec3(bytes: &[u8]) -> Vec<Vec3> {
    bytes
        .chunks_exact(12)
        .map(|c| {
            let f = |k: usize| f32::from_le_bytes([c[k], c[k + 1], c[k + 2], c[k + 3]]);
            Vec3::new(f(0), f(4), f(8))
        })
        .collect()
}

fn to_items<const N: usize>(bytes: &[u8]) -> Vec<[u32; N]> {
    bytes
        .chunks_exact(4 * N)
        .map(|c| {
            std::array::from_fn(|k| {
                u32::from_le_bytes([c[4 * k], c[4 * k + 1], c[4 * k + 2], c[4 * k + 3]])
            })
        })
        .collect()
}

fn content_error(error: ContentError, values: &Slug, indices: &Slug) -> BundleError {
    match error {
        ContentError::NonFinite { element } => BundleError::NonFiniteValue {
            blob: values.clone(),
            element,
        },
        ContentError::IndexOutOfRange {
            element,
            value,
            limit,
        } => BundleError::IndexOutOfRange {
            blob: indices.clone(),
            element,
            value,
            limit,
        },
        ContentError::NotIncreasing { element } => BundleError::FixedNodesNotIncreasing {
            blob: indices.clone(),
            element,
        },
        ContentError::RepeatedIndex { item } => BundleError::RepeatedTriangleVertex {
            blob: indices.clone(),
            triangle: item,
        },
        ContentError::NotPositive { item } => BundleError::TetrahedronNotPositive {
            blob: indices.clone(),
            tetrahedron: item,
        },
        // Impossible after step 7 (the shapes are consistent); reported, not assumed.
        ContentError::ShapeMismatch => BundleError::ManifestConstraint(ContractError::new(
            format!("blobs.{values}.shape"),
            "the blob does not match the counts of the manifest",
        )),
    }
}

/// Step 9 and construction of the immutable case.
fn build_case(
    manifest: CaseManifest,
    manifest_bytes: Vec<u8>,
    signature: SignatureStatus,
    mut data: BTreeMap<Slug, Vec<u8>>,
) -> Result<CaseData, BundleError> {
    let phase_count = usize::from(manifest.anatomy.cycle.phase_count);
    let mut surfaces = Vec::with_capacity(manifest.anatomy.surfaces.len());
    for surface in &manifest.anatomy.surfaces {
        // Shapes were checked in step 7: positions [phase_count, vertex_count, 3].
        let vertex_count = manifest
            .blobs
            .get(&surface.positions)
            .and_then(|b| b.shape.get(1))
            .map_or(0, |&v| v as usize);
        let positions = data
            .get(&surface.positions)
            .map_or_else(Vec::new, |b| to_vec3(b));
        let triangles = data
            .get(&surface.indices)
            .map_or_else(Vec::new, |b| to_items::<3>(b));
        let built = SurfaceData::new(
            surface.id.clone(),
            phase_count,
            vertex_count,
            positions,
            triangles,
        )
        .map_err(|e| content_error(e, &surface.positions, &surface.indices))?;
        surfaces.push(built);
    }
    let sim_region = match &manifest.sim_region {
        None => None,
        Some(region) => {
            let nodes = data
                .remove(&region.nodes)
                .map_or_else(Vec::new, |b| to_vec3(&b));
            let tetrahedra = data
                .remove(&region.tetrahedra)
                .map_or_else(Vec::new, |b| to_items::<4>(&b));
            let fixed = data.remove(&region.fixed_nodes).map_or_else(Vec::new, |b| {
                to_items::<1>(&b).into_iter().map(|[k]| k).collect()
            });
            let built = SimRegionData::new(nodes, tetrahedra, fixed, region.rest_phase_index)
                .map_err(|e| match (e.blob, e.error) {
                    (SimRegionBlob::Tetrahedra, ContentError::RepeatedIndex { item }) => {
                        BundleError::RepeatedTetrahedronNode {
                            blob: region.tetrahedra.clone(),
                            tetrahedron: item,
                        }
                    }
                    (SimRegionBlob::Nodes, error) => {
                        content_error(error, &region.nodes, &region.nodes)
                    }
                    (SimRegionBlob::Tetrahedra, error) => {
                        content_error(error, &region.nodes, &region.tetrahedra)
                    }
                    (SimRegionBlob::FixedNodes, error) => {
                        content_error(error, &region.nodes, &region.fixed_nodes)
                    }
                })?;
            Some(built)
        }
    };
    drop(data);
    Ok(CaseData::new(
        manifest,
        manifest_bytes,
        signature,
        surfaces,
        sim_region,
    ))
}

/// Loads and verifies the bundle in directory `dir` (`specs/case-bundle.md`, section 6).
///
/// Returns an immutable [`CaseData`] only when every step passed (steps 3 and 4 excepted under
/// [`SignaturePolicy::AllowUnsigned`], which leaves the mark in the result). The first failing
/// step gives the error; nothing partially loaded is returned. Files not listed in the
/// manifest are ignored. Only regular files are read: a symbolic link or a special file
/// anywhere below `dir` is refused (`dir` itself may be a link).
pub fn load_bundle(
    dir: &Path,
    ring: &KeyRing,
    policy: &LoadPolicy,
) -> Result<CaseData, BundleError> {
    let root = fsutil::canonical_root(dir)?;

    // Step 1.
    let bytes = read_manifest(&root, policy)?;
    let document =
        strict_json::parse(&bytes).map_err(|e| BundleError::ManifestMalformed(e.to_string()))?;
    if !document.is_object() {
        return Err(BundleError::ManifestMalformed(
            "the manifest is not a JSON object".to_owned(),
        ));
    }

    // Step 2, and the key identifier (the only value used before the signature).
    let key_id = match signing_key_id(&bytes) {
        Ok(key_id) => Some(key_id),
        Err(ManifestError::UnsupportedFormat(v)) => return Err(BundleError::UnsupportedFormat(v)),
        // `bundle_format` that is not a version number, or `signing.key_id` missing or
        // malformed: schema violations (step 6) found while looking for the key. Without a
        // key the signature cannot be checked, so they are reported now.
        Err(ManifestError::Invalid(message)) => match policy.signature {
            SignaturePolicy::Required => return Err(BundleError::ManifestSchema(message)),
            SignaturePolicy::AllowUnsigned => None,
        },
    };

    // Steps 3 and 4.
    let signature = match (policy.signature, key_id) {
        (SignaturePolicy::Required, Some(key_id)) => verify_signature(&root, ring, key_id, &bytes)?,
        _ => SignatureStatus::NotVerified,
    };

    // Step 5.
    if let Some(expected) = policy.expected_manifest_sha256 {
        let actual = Sha256Hex::of(&bytes);
        if actual != expected {
            return Err(BundleError::ManifestHashMismatch { expected, actual });
        }
    }

    // Steps 6 and 7.
    let manifest = decode(&document, &bytes)?;
    drop(document);

    // Step 8.
    let data = read_blobs(&root, &manifest, policy)?;

    // Step 9.
    build_case(manifest, bytes, signature, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_paths_are_named() {
        assert_eq!(unsafe_path("blobs/a.bin"), None);
        assert_eq!(unsafe_path("/etc/passwd"), Some(UnsafePathReason::Absolute));
        assert_eq!(unsafe_path("\\x"), Some(UnsafePathReason::Absolute));
        assert_eq!(unsafe_path("C:x"), Some(UnsafePathReason::Absolute));
        assert_eq!(
            unsafe_path("../sim_nodes.bin"),
            Some(UnsafePathReason::ParentComponent)
        );
        assert_eq!(
            unsafe_path("blobs/../../x.bin"),
            Some(UnsafePathReason::ParentComponent)
        );
        assert_eq!(
            unsafe_path("blobs\\..\\x.bin"),
            Some(UnsafePathReason::ParentComponent)
        );
        assert_eq!(
            unsafe_path("blobs//a.bin"),
            Some(UnsafePathReason::NotNormal)
        );
        assert_eq!(unsafe_path("./a.bin"), Some(UnsafePathReason::NotNormal));
        assert_eq!(unsafe_path(""), Some(UnsafePathReason::NotNormal));
        assert_eq!(
            unsafe_path("blobs/a\u{0}.bin"),
            Some(UnsafePathReason::NotNormal)
        );
    }

    #[test]
    fn little_endian_decoding() {
        let bytes: Vec<u8> = [1.5f32, -2.0, 0.25]
            .iter()
            .flat_map(|f| f.to_le_bytes())
            .collect();
        assert_eq!(to_vec3(&bytes), vec![Vec3::new(1.5, -2.0, 0.25)]);
        let bytes: Vec<u8> = [1u32, 2, 0xdead_beef, 4]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        assert_eq!(to_items::<4>(&bytes), vec![[1, 2, 0xdead_beef, 4]]);
        assert_eq!(to_items::<2>(&bytes), vec![[1, 2], [0xdead_beef, 4]]);
    }
}
