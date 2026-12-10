//! Multi-view camera rig and quilt layout math for light-field displays.
//!
//! Vendor-neutral, pure math: this crate produces the camera geometry of a
//! horizontal-parallax multi-view rig ([`ViewRig`]) and the tiling of the
//! views into a single image ([`QuiltLayout`]). It renders nothing and knows
//! nothing about the optics, calibration or subpixel layout of any display.
//!
//! Conventions (also stated in the crate README):
//!
//! - right-handed coordinates, metres, radians;
//! - eye space looks along `-Z` with `+X` right and `+Y` up;
//! - matrices are `glam` matrices (column-major storage, column vectors):
//!   `clip = projection * view * world`;
//! - the depth range of normalised device coordinates is selected with
//!   [`ClipDepthRange`];
//! - view index 0 is the eye with the most negative offset along the rig's
//!   right axis.
//!
//! ```
//! use glam::Vec3;
//! use starkpel_lightfield::{
//!     ClipDepthRange, PixelOrigin, QuiltLayout, QuiltOrder, QuiltParams, RigPose, ViewPlacement,
//!     ViewRig, ViewRigParams, ViewSpacing,
//! };
//!
//! let eye = Vec3::new(0.0, 0.4, 0.6);
//! let target = Vec3::new(0.0, 0.1, 0.0);
//! let rig = ViewRig::new(ViewRigParams {
//!     view_count: 8,
//!     view_cone_rad: 40.0_f32.to_radians(),
//!     focal_distance_m: (target - eye).length(),
//!     vertical_fov_rad: 20.0_f32.to_radians(),
//!     aspect_ratio: 16.0 / 9.0,
//!     near_m: 0.2,
//!     far_m: 2.0,
//!     center_pose: RigPose::look_at(eye, target, Vec3::Y)?,
//!     spacing: ViewSpacing::EqualAngle,
//!     placement: ViewPlacement::EdgeAligned,
//! })?;
//! let views = rig.views(ClipDepthRange::NegativeOneToOne);
//! assert_eq!(views.len(), 8);
//! assert!(views[0].offset_m < 0.0 && views[7].offset_m > 0.0);
//!
//! let quilt = QuiltLayout::new(QuiltParams {
//!     columns: 4,
//!     rows: 2,
//!     width_px: 2048,
//!     height_px: 1024,
//!     view_count: 8,
//!     order: QuiltOrder::BottomLeft,
//! })?;
//! let description = rig
//!     .describe(ClipDepthRange::NegativeOneToOne)
//!     .with_quilt(&quilt, PixelOrigin::BottomLeft)?;
//! assert_eq!(description.views.len(), 8);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![warn(missing_docs)]

mod description;
mod error;
mod quilt;
mod rig;

pub use description::{QuiltDescription, ViewSetDescription, VIEW_SET_FORMAT_VERSION};
pub use error::{DescriptionError, QuiltError, RigError};
pub use quilt::{PixelOrigin, QuiltLayout, QuiltOrder, QuiltParams, TileRect};
pub use rig::{
    ClipDepthRange, RigPose, ViewCamera, ViewPlacement, ViewRig, ViewRigParams, ViewSpacing,
};

/// Largest accepted number of views.
///
/// Implementation guard that bounds the memory allocated for parameters that
/// may come from a configuration file or the network. It is not a property of
/// any display.
pub const MAX_VIEW_COUNT: u32 = 1024;

/// Largest accepted absolute value, in metres, of each coordinate of the rig
/// position and of the focal plane centre.
///
/// It is the bound of the `vec3` definition of the `view-set-description`
/// contract (`contracts/jsonschema/common.schema.json`): a rig outside it
/// could not be described in a contract-valid document. It is not a property
/// of any display.
pub const MAX_COORDINATE_M: f32 = 1.0e6;
