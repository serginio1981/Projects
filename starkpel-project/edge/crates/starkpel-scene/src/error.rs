//! Typed errors of bundle loading, with the step of `specs/case-bundle.md` (section 6) that
//! failed and the contract code reported in `shadow-reported.cases[].error`.

use std::fmt;
use std::io;

use starkpel_core::crypto::Sha256Hex;
use starkpel_core::ids::{KeyId, Slug};
use starkpel_core::mqtt::CaseSyncError;
use starkpel_core::ContractError;
use thiserror::Error;

/// A file of a bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleFile {
    /// `manifest.json`.
    Manifest,
    /// `manifest.sig`.
    Signature,
    /// The `blobs` directory.
    BlobsDirectory,
    /// `blobs/<name>.bin`.
    Blob(Slug),
}

impl fmt::Display for BundleFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BundleFile::Manifest => f.write_str("manifest.json"),
            BundleFile::Signature => f.write_str("manifest.sig"),
            BundleFile::BlobsDirectory => f.write_str("blobs/"),
            BundleFile::Blob(name) => write!(f, "blobs/{name}.bin"),
        }
    }
}

/// Why an entry of the bundle directory was not opened as a plain file (or directory).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsafeFileReason {
    /// A symbolic link whose target is inside the bundle. Rejected as well: a bundle is a
    /// tree of plain files.
    SymlinkInsideBundle,
    /// A symbolic link whose target is outside the bundle directory.
    SymlinkOutsideBundle,
    /// A symbolic link whose target does not exist.
    DanglingSymlink,
    /// Not a regular file (a directory, a FIFO, a device…), or `blobs` is not a directory.
    NotRegularFile,
    /// The entry changed between the check and the opening (another file was opened).
    ChangedWhileOpening,
}

impl fmt::Display for UnsafeFileReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            UnsafeFileReason::SymlinkInsideBundle => "is a symbolic link",
            UnsafeFileReason::SymlinkOutsideBundle => {
                "is a symbolic link that leaves the bundle directory"
            }
            UnsafeFileReason::DanglingSymlink => "is a symbolic link to nothing",
            UnsafeFileReason::NotRegularFile => "is not a regular file",
            UnsafeFileReason::ChangedWhileOpening => "changed while it was being opened",
        })
    }
}

/// Why the `path` of a blob descriptor is unsafe. The schema pattern already forbids all of
/// these; the loader names them before the schema check so that the error is specific.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsafePathReason {
    /// Starts with `/` or `\`, or names a drive (`C:`).
    Absolute,
    /// Has a `..` component.
    ParentComponent,
    /// Has a `\`, an empty or `.` component, or a control character.
    NotNormal,
}

impl fmt::Display for UnsafePathReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            UnsafePathReason::Absolute => "is absolute",
            UnsafePathReason::ParentComponent => "climbs out with `..`",
            UnsafePathReason::NotNormal => "is not a plain relative path",
        })
    }
}

/// Why a bundle was not loaded. Every variant is one cause of the failure-mode table; none of
/// them comes with a partially loaded case.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BundleError {
    // ---- step 1: manifest.json exists and is strict JSON -----------------------------------
    /// The bundle directory itself cannot be used (missing, not a directory, unreadable).
    #[error("bundle directory cannot be used: {kind}")]
    BundleDirectory {
        /// What the operating system said.
        kind: io::ErrorKind,
    },
    /// `manifest.json` does not exist.
    #[error("manifest.json is missing")]
    ManifestMissing,
    /// `manifest.json` is larger than the reader accepts.
    #[error("manifest.json has {size} bytes; the limit is {limit}")]
    ManifestTooLarge {
        /// Size on disk.
        size: u64,
        /// Limit of the load policy.
        limit: u64,
    },
    /// `manifest.json` is not strict JSON (UTF-8 without BOM, no duplicate keys…) or is not an
    /// object, or its `signing.key_id` cannot be read.
    #[error("manifest.json is malformed: {0}")]
    ManifestMalformed(String),

    // ---- step 2 ------------------------------------------------------------------------------
    /// `bundle_format` is a version this reader does not know.
    #[error("bundle_format {0} is not supported")]
    UnsupportedFormat(u64),

    // ---- step 3 ------------------------------------------------------------------------------
    /// `signing.key_id` is not in the trust store with the `bundle` usage.
    #[error("signing key `{0}` is not trusted for bundles")]
    UnknownKey(KeyId),

    // ---- step 4 ------------------------------------------------------------------------------
    /// `manifest.sig` does not exist.
    #[error("manifest.sig is missing")]
    SignatureMissing,
    /// `manifest.sig` is not 64 bytes long.
    #[error("manifest.sig has {0} bytes instead of 64")]
    SignatureLength(u64),
    /// The signature does not verify over the exact bytes of `manifest.json`.
    #[error("manifest.sig does not verify over manifest.json")]
    SignatureMismatch,

    // ---- step 5 ------------------------------------------------------------------------------
    /// The SHA-256 of `manifest.json` is not the one the caller expected.
    #[error("manifest_sha256 is {actual}, expected {expected}")]
    ManifestHashMismatch {
        /// What the desired state or the ticket names.
        expected: Sha256Hex,
        /// SHA-256 of the bytes found.
        actual: Sha256Hex,
    },

    // ---- step 6: schema ----------------------------------------------------------------------
    /// The `path` of a blob descriptor is absolute or leaves the bundle.
    #[error("blob `{name}` has the unsafe path `{path}`: it {reason}")]
    UnsafeBlobPath {
        /// Key of the blob in `blobs`.
        name: String,
        /// The path as written.
        path: String,
        /// What is wrong with it.
        reason: UnsafePathReason,
    },
    /// `source.kind` is `deidentified_study` and there is no de-identification attestation.
    #[error("a de-identified study needs its de-identification attestation")]
    MissingDeidAttestation,
    /// The manifest does not conform to `case-manifest.schema.json`.
    #[error("manifest does not conform to its schema: {0}")]
    ManifestSchema(String),

    // ---- step 7 ------------------------------------------------------------------------------
    /// A cross constraint of the manifest (`specs/case-bundle.md`, section 7, group A) does not
    /// hold: a blob of the wrong type or shape, a size that does not follow from the shape…
    #[error("manifest breaks a cross constraint: {0}")]
    ManifestConstraint(ContractError),

    // ---- step 8: files of the blobs ----------------------------------------------------------
    /// A blob is larger than the load policy accepts (checked before reading it).
    #[error("blob `{name}` declares {byte_length} bytes; the limit is {limit}")]
    BlobTooLarge {
        /// Blob name.
        name: Slug,
        /// Declared size.
        byte_length: u64,
        /// Limit of the load policy.
        limit: u64,
    },
    /// The blobs together are larger than the load policy accepts.
    #[error("the blobs declare {total} bytes in all; the limit is {limit}")]
    BundleTooLarge {
        /// Sum of the declared sizes.
        total: u64,
        /// Limit of the load policy.
        limit: u64,
    },
    /// A listed blob does not exist.
    #[error("blob `{name}` is missing")]
    BlobMissing {
        /// Blob name.
        name: Slug,
    },
    /// The size of a blob file is not its `byte_length` (truncated or with extra bytes).
    #[error("blob `{name}` has {actual} bytes instead of {expected}")]
    BlobSizeMismatch {
        /// Blob name.
        name: Slug,
        /// `byte_length` of the manifest.
        expected: u64,
        /// Size found.
        actual: u64,
    },
    /// The SHA-256 of a blob file is not its `sha256`.
    #[error("blob `{name}` has SHA-256 {actual}, expected {expected}")]
    BlobHashMismatch {
        /// Blob name.
        name: Slug,
        /// `sha256` of the manifest.
        expected: Sha256Hex,
        /// SHA-256 of the bytes found.
        actual: Sha256Hex,
    },

    // ---- steps 1, 4 and 8: the file system ---------------------------------------------------
    /// An entry of the bundle is a symbolic link, not a regular file, or changed while it was
    /// opened.
    #[error("{file} {reason}")]
    UnsafeFile {
        /// Which file.
        file: BundleFile,
        /// What is wrong with it.
        reason: UnsafeFileReason,
    },
    /// Reading a file failed.
    #[error("cannot read {file}: {kind}")]
    Io {
        /// Which file.
        file: BundleFile,
        /// What the operating system said.
        kind: io::ErrorKind,
    },

    // ---- step 9: content of the blobs (section 7, group B) -----------------------------------
    /// An `f32` value is NaN or infinite.
    #[error("blob `{blob}` has a non-finite value at element {element}")]
    NonFiniteValue {
        /// Blob name.
        blob: Slug,
        /// Index of the element in the flat array.
        element: u64,
    },
    /// An index is not below the number of vertices or nodes it refers to.
    #[error("blob `{blob}` has index {value} at element {element}; it must be below {limit}")]
    IndexOutOfRange {
        /// Blob name.
        blob: Slug,
        /// Index of the element in the flat array.
        element: u64,
        /// The index found.
        value: u32,
        /// Number of vertices or nodes.
        limit: u64,
    },
    /// `fixed_nodes` is not strictly increasing.
    #[error("blob `{blob}` is not strictly increasing at element {element}")]
    FixedNodesNotIncreasing {
        /// Blob name.
        blob: Slug,
        /// First element that is not greater than the previous one.
        element: u64,
    },
    /// A tetrahedron repeats a node.
    #[error("tetrahedron {tetrahedron} of `{blob}` repeats a node")]
    RepeatedTetrahedronNode {
        /// Blob name.
        blob: Slug,
        /// Index of the tetrahedron.
        tetrahedron: u64,
    },
    /// A tetrahedron is not positively oriented (inverted or flat).
    #[error("tetrahedron {tetrahedron} of `{blob}` is not positively oriented")]
    TetrahedronNotPositive {
        /// Blob name.
        blob: Slug,
        /// Index of the tetrahedron.
        tetrahedron: u64,
    },
    /// A triangle repeats a vertex.
    #[error("triangle {triangle} of `{blob}` repeats a vertex")]
    RepeatedTriangleVertex {
        /// Blob name.
        blob: Slug,
        /// Index of the triangle.
        triangle: u64,
    },
}

impl BundleError {
    /// The verification step of `specs/case-bundle.md`, section 6, that failed (1 to 9).
    #[must_use]
    pub fn step(&self) -> u8 {
        match self {
            BundleError::BundleDirectory { .. }
            | BundleError::ManifestMissing
            | BundleError::ManifestTooLarge { .. }
            | BundleError::ManifestMalformed(_) => 1,
            BundleError::UnsupportedFormat(_) => 2,
            BundleError::UnknownKey(_) => 3,
            BundleError::SignatureMissing
            | BundleError::SignatureLength(_)
            | BundleError::SignatureMismatch => 4,
            BundleError::ManifestHashMismatch { .. } => 5,
            BundleError::UnsafeBlobPath { .. }
            | BundleError::MissingDeidAttestation
            | BundleError::ManifestSchema(_) => 6,
            BundleError::ManifestConstraint(_) => 7,
            BundleError::BlobTooLarge { .. }
            | BundleError::BundleTooLarge { .. }
            | BundleError::BlobMissing { .. }
            | BundleError::BlobSizeMismatch { .. }
            | BundleError::BlobHashMismatch { .. } => 8,
            BundleError::UnsafeFile { file, .. } | BundleError::Io { file, .. } => match file {
                BundleFile::Manifest => 1,
                BundleFile::Signature => 4,
                BundleFile::BlobsDirectory | BundleFile::Blob(_) => 8,
            },
            BundleError::NonFiniteValue { .. }
            | BundleError::IndexOutOfRange { .. }
            | BundleError::FixedNodesNotIncreasing { .. }
            | BundleError::RepeatedTetrahedronNode { .. }
            | BundleError::TetrahedronNotPositive { .. }
            | BundleError::RepeatedTriangleVertex { .. } => 9,
        }
    }

    /// The code of `shadow-reported.cases[].error` for this failure: the code of its step
    /// (`specs/case-bundle.md`, section 6).
    ///
    /// Two assignments are assumptions of this crate, because the contract does not list
    /// them: a size limit of the load policy (`BlobTooLarge`, `BundleTooLarge`,
    /// `ManifestTooLarge`) is `manifest_invalid`, and an unsafe or unreadable blob file is
    /// `hash_mismatch` (the blob, as the manifest describes it, is not there).
    #[must_use]
    pub fn code(&self) -> CaseSyncError {
        match self {
            BundleError::BlobTooLarge { .. } | BundleError::BundleTooLarge { .. } => {
                CaseSyncError::ManifestInvalid
            }
            _ => match self.step() {
                2 => CaseSyncError::UnsupportedFormat,
                3 => CaseSyncError::UnknownKey,
                4 => CaseSyncError::SignatureInvalid,
                5 | 8 => CaseSyncError::HashMismatch,
                _ => CaseSyncError::ManifestInvalid,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slug(s: &str) -> Slug {
        Slug::new(s).unwrap()
    }

    #[test]
    fn every_step_maps_to_the_code_of_the_contract_table() {
        let key = KeyId::new("k").unwrap();
        let cases: Vec<(BundleError, u8, CaseSyncError)> = vec![
            (
                BundleError::ManifestMissing,
                1,
                CaseSyncError::ManifestInvalid,
            ),
            (
                BundleError::ManifestMalformed("x".into()),
                1,
                CaseSyncError::ManifestInvalid,
            ),
            (
                BundleError::UnsafeFile {
                    file: BundleFile::Manifest,
                    reason: UnsafeFileReason::SymlinkOutsideBundle,
                },
                1,
                CaseSyncError::ManifestInvalid,
            ),
            (
                BundleError::UnsupportedFormat(2),
                2,
                CaseSyncError::UnsupportedFormat,
            ),
            (BundleError::UnknownKey(key), 3, CaseSyncError::UnknownKey),
            (
                BundleError::SignatureMissing,
                4,
                CaseSyncError::SignatureInvalid,
            ),
            (
                BundleError::Io {
                    file: BundleFile::Signature,
                    kind: io::ErrorKind::PermissionDenied,
                },
                4,
                CaseSyncError::SignatureInvalid,
            ),
            (
                BundleError::ManifestHashMismatch {
                    expected: Sha256Hex::ZERO,
                    actual: Sha256Hex::of(b""),
                },
                5,
                CaseSyncError::HashMismatch,
            ),
            (
                BundleError::MissingDeidAttestation,
                6,
                CaseSyncError::ManifestInvalid,
            ),
            (
                BundleError::ManifestConstraint(ContractError::new("blobs.x.shape", "bad")),
                7,
                CaseSyncError::ManifestInvalid,
            ),
            (
                BundleError::BlobMissing { name: slug("x") },
                8,
                CaseSyncError::HashMismatch,
            ),
            (
                BundleError::UnsafeFile {
                    file: BundleFile::Blob(slug("x")),
                    reason: UnsafeFileReason::SymlinkOutsideBundle,
                },
                8,
                CaseSyncError::HashMismatch,
            ),
            (
                BundleError::BlobTooLarge {
                    name: slug("x"),
                    byte_length: 9,
                    limit: 8,
                },
                8,
                CaseSyncError::ManifestInvalid,
            ),
            (
                BundleError::TetrahedronNotPositive {
                    blob: slug("t"),
                    tetrahedron: 0,
                },
                9,
                CaseSyncError::ManifestInvalid,
            ),
        ];
        for (error, step, code) in cases {
            assert_eq!(error.step(), step, "{error}");
            assert_eq!(error.code(), code, "{error}");
            assert!(!error.to_string().is_empty());
        }
        assert_eq!(
            BundleFile::Blob(slug("sim_nodes")).to_string(),
            "blobs/sim_nodes.bin"
        );
    }
}
