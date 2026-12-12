//! The case loaded on the table: bundle loading and verification, the local content-addressed
//! case store, 4D playback of the recorded cycle, and the scene state that is not simulation
//! (model transform, clip plane, measurements, annotations, mode and tool, landmark queries,
//! A/B alternatives).
//!
//! Research prototype. Not a medical device. Do not use for clinical decisions.
//!
//! Pure and deterministic except for the file input and output of [`load_bundle`] and
//! [`CaseStore`]. Formats are those of `contracts/` (`specs/case-bundle.md`,
//! `specs/coordinate-frames.md`, `specs/ws-protocol.md`); the DTOs come from `starkpel-core`.

mod alternatives;
mod case;
mod error;
mod fsutil;
mod landmarks;
mod loader;
mod playback;
mod scene;
mod store;

#[cfg(feature = "test-support")]
pub mod test_support;

pub use alternatives::{
    Alternative, AlternativeSummary, Alternatives, Comparison, LandmarkMinDistance, MetricPair,
};
pub use case::{
    tet_signed_volume6, CaseData, ContentError, SignatureStatus, SimRegionBlob,
    SimRegionContentError, SimRegionData, SurfaceData,
};
pub use error::{BundleError, BundleFile, UnsafeFileReason, UnsafePathReason};
pub use landmarks::{LandmarkDistance, LandmarkError, LandmarkSet, Margin, Probe};
pub use loader::{
    load_bundle, LoadPolicy, SignaturePolicy, DEFAULT_MAX_BLOB_BYTES, DEFAULT_MAX_BUNDLE_BYTES,
    DEFAULT_MAX_MANIFEST_BYTES,
};
pub use playback::{interpolate_phase, CyclePlayer, PlaybackError, MAX_SPEED, MAX_TICK_RATE_HZ};
pub use scene::{
    point_distance_mm, polyline_length_mm, ClipPlane, MeasureContext, ModelTransform, ScaleLimits,
    ScaleOutcome, SceneError, ScenePieces, SceneSnapshot, SceneState, MAX_ANNOTATIONS,
    MAX_MEASUREMENTS,
};
pub use store::{AddOutcome, AddStatus, CaseStore, StoreError};
