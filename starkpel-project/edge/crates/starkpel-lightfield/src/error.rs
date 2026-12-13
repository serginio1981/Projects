//! Typed errors of the crate.

use thiserror::Error;

/// Errors reported while validating [`crate::ViewRigParams`] or building a
/// [`crate::RigPose`].
#[derive(Debug, Clone, Copy, PartialEq, Error)]
pub enum RigError {
    /// `view_count` is zero or exceeds [`crate::MAX_VIEW_COUNT`].
    #[error("view_count must be in 1..={max}, got {got}")]
    ViewCountOutOfRange {
        /// Rejected value.
        got: u32,
        /// Largest accepted value.
        max: u32,
    },
    /// A scalar, vector or quaternion parameter is NaN or infinite.
    #[error("parameter `{name}` must be finite")]
    NonFinite {
        /// Name of the offending parameter.
        name: &'static str,
    },
    /// The view cone is not strictly between 0 and pi radians.
    #[error("view_cone_rad must be in the open interval (0, pi), got {got}")]
    ViewConeOutOfRange {
        /// Rejected value, in radians.
        got: f32,
    },
    /// The vertical field of view is not strictly between 0 and pi radians.
    #[error("vertical_fov_rad must be in the open interval (0, pi), got {got}")]
    VerticalFovOutOfRange {
        /// Rejected value, in radians.
        got: f32,
    },
    /// The aspect ratio is zero or negative.
    #[error("aspect_ratio must be greater than zero, got {got}")]
    AspectRatioNotPositive {
        /// Rejected value.
        got: f32,
    },
    /// The focal distance is zero or negative.
    #[error("focal_distance_m must be greater than zero, got {got}")]
    FocalDistanceNotPositive {
        /// Rejected value, in metres.
        got: f32,
    },
    /// The near plane distance is zero or negative.
    #[error("near_m must be greater than zero, got {got}")]
    NearNotPositive {
        /// Rejected value, in metres.
        got: f32,
    },
    /// The near plane is not strictly closer than the far plane.
    #[error("near_m ({near_m}) must be less than far_m ({far_m})")]
    NearNotLessThanFar {
        /// Near plane distance, in metres.
        near_m: f32,
        /// Far plane distance, in metres.
        far_m: f32,
    },
    /// The focal plane lies outside the clipped depth range.
    #[error(
        "focal_distance_m ({focal_distance_m}) must lie within [near_m, far_m] = [{near_m}, {far_m}]"
    )]
    FocalPlaneOutsideDepthRange {
        /// Focal distance, in metres.
        focal_distance_m: f32,
        /// Near plane distance, in metres.
        near_m: f32,
        /// Far plane distance, in metres.
        far_m: f32,
    },
    /// The orientation quaternion has zero length, so it encodes no rotation.
    #[error("center_pose.orientation must be a non-zero quaternion")]
    ZeroOrientation,
    /// The parameters are individually valid but a value derived from them
    /// overflows (or collapses to zero) when stored as `f32`.
    #[error("derived quantity `{quantity}` is not representable as a finite, non-degenerate f32")]
    NotRepresentable {
        /// Name of the derived quantity.
        quantity: &'static str,
    },
    /// A component of `center_pose.position` lies outside
    /// `[-MAX_COORDINATE_M, MAX_COORDINATE_M]` ([`crate::MAX_COORDINATE_M`]).
    #[error("center_pose.position must be within +/-{limit_m} m on every axis")]
    PositionOutOfRange {
        /// Largest accepted absolute value of a coordinate, in metres.
        limit_m: f32,
    },
    /// A component of the centre of the focal plane lies outside
    /// `[-MAX_COORDINATE_M, MAX_COORDINATE_M]` ([`crate::MAX_COORDINATE_M`]).
    #[error("the centre of the focal plane must be within +/-{limit_m} m on every axis")]
    FocalPlaneCenterOutOfRange {
        /// Largest accepted absolute value of a coordinate, in metres.
        limit_m: f32,
    },
    /// `RigPose::look_at` was given the same point as position and target.
    #[error("look_at: position and target coincide")]
    LookAtCoincidentPoints,
    /// `RigPose::look_at` was given an up hint that is zero or (nearly)
    /// parallel to the viewing direction.
    #[error("look_at: up hint is zero or parallel to the viewing direction")]
    LookAtDegenerateUp,
}

/// Errors reported while validating [`crate::QuiltParams`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum QuiltError {
    /// `columns` or `rows` is zero.
    #[error("quilt grid must have at least one column and one row, got {columns}x{rows}")]
    EmptyGrid {
        /// Requested number of columns.
        columns: u32,
        /// Requested number of rows.
        rows: u32,
    },
    /// `columns * rows` does not fit in a `u32`.
    #[error("quilt grid {columns}x{rows} has too many cells")]
    GridTooLarge {
        /// Requested number of columns.
        columns: u32,
        /// Requested number of rows.
        rows: u32,
    },
    /// `width_px` is not a positive multiple of `columns`.
    #[error("width_px ({width_px}) must be a positive multiple of columns ({columns})")]
    WidthNotMultipleOfColumns {
        /// Requested quilt width, in pixels.
        width_px: u32,
        /// Requested number of columns.
        columns: u32,
    },
    /// `height_px` is not a positive multiple of `rows`.
    #[error("height_px ({height_px}) must be a positive multiple of rows ({rows})")]
    HeightNotMultipleOfRows {
        /// Requested quilt height, in pixels.
        height_px: u32,
        /// Requested number of rows.
        rows: u32,
    },
    /// `view_count` is zero or exceeds [`crate::MAX_VIEW_COUNT`].
    #[error("view_count must be in 1..={max}, got {got}")]
    ViewCountOutOfRange {
        /// Rejected value.
        got: u32,
        /// Largest accepted value.
        max: u32,
    },
    /// There are more views than cells in the grid.
    #[error("{view_count} views do not fit in a grid of {cells} cells")]
    MoreViewsThanCells {
        /// Requested number of views.
        view_count: u32,
        /// Number of cells in the grid (`columns * rows`).
        cells: u32,
    },
}

/// Errors reported while assembling, validating or deserialising a
/// [`crate::ViewSetDescription`].
#[derive(Debug, Clone, Copy, PartialEq, Error)]
pub enum DescriptionError {
    /// The quilt layout was built for a different number of views than the rig.
    #[error("quilt layout holds {quilt_views} views but the rig has {rig_views}")]
    ViewCountMismatch {
        /// Number of views of the rig.
        rig_views: u32,
        /// Number of views of the quilt layout.
        quilt_views: u32,
    },
    /// `format_version` is not [`crate::VIEW_SET_FORMAT_VERSION`].
    #[error("unsupported format_version {got}, expected {expected}")]
    UnsupportedFormatVersion {
        /// Version found in the description.
        got: u32,
        /// The only version this crate reads and writes.
        expected: u32,
    },
    /// The embedded rig parameters do not pass [`crate::ViewRig::new`].
    #[error("invalid rig parameters: {0}")]
    InvalidRigParams(#[source] RigError),
    /// The embedded quilt parameters do not pass [`crate::QuiltLayout::new`].
    #[error("invalid quilt parameters: {0}")]
    InvalidQuiltParams(#[source] QuiltError),
    /// A field breaks a constraint of the `view-set-description` contract
    /// (value out of range, wrong length, or inconsistent with another field).
    #[error("`{field}` {problem}")]
    Inconsistent {
        /// JSON name of the offending field.
        field: &'static str,
        /// What is wrong with it.
        problem: &'static str,
    },
}
