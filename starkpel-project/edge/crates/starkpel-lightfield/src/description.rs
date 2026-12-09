//! Serialisable description of a view set, meant to be sent to the components
//! that draw (a display driver adapter, the web simulator).
//!
//! The types here are plain data. Deserialising one does **not** re-validate
//! it; a consumer that needs validated geometry rebuilds it from the embedded
//! parameters with [`ViewRig::new`] and [`QuiltLayout::new`].

use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::error::DescriptionError;
use crate::quilt::{PixelOrigin, QuiltLayout, QuiltParams, TileRect};
use crate::rig::{ClipDepthRange, ViewCamera, ViewRig, ViewRigParams};

/// Value of [`ViewSetDescription::format_version`] written by this crate.
pub const VIEW_SET_FORMAT_VERSION: u32 = 1;

/// Quilt layout resolved to one rectangle per view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuiltDescription {
    /// Parameters of the layout.
    pub params: QuiltParams,
    /// Pixel origin used by `view_rects`.
    pub pixel_origin: PixelOrigin,
    /// Width of every tile, in pixels.
    pub tile_width_px: u32,
    /// Height of every tile, in pixels.
    pub tile_height_px: u32,
    /// Rectangle of each view, indexed by view index.
    pub view_rects: Vec<TileRect>,
}

/// Everything a renderer needs to draw the views of one rig.
///
/// Matrices are serialised by `glam` as flat arrays of 16 numbers in
/// column-major order, vectors as `[x, y, z]` and the quaternion as
/// `[x, y, z, w]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewSetDescription {
    /// Version of this structure ([`VIEW_SET_FORMAT_VERSION`]).
    pub format_version: u32,
    /// Depth convention of the projection matrices in `views`.
    pub clip_depth: ClipDepthRange,
    /// Parameters the rig was built from.
    pub params: ViewRigParams,
    /// World-space centre of the focal plane window, in metres.
    pub focal_plane_center: Vec3,
    /// Half width and half height of the focal plane window, in metres.
    pub focal_plane_half_size_m: Vec2,
    /// Observer zone boundaries, in radians (`view_count + 1` entries); see
    /// [`ViewRig::observer_zone_edges_rad`].
    pub observer_zone_edges_rad: Vec<f32>,
    /// One camera per view, ordered by index.
    pub views: Vec<ViewCamera>,
    /// Quilt layout, if the consumer tiles the views into one image.
    pub quilt: Option<QuiltDescription>,
}

impl QuiltLayout {
    /// Resolves the layout to one rectangle per view.
    #[must_use]
    pub fn describe(&self, pixel_origin: PixelOrigin) -> QuiltDescription {
        QuiltDescription {
            params: *self.params(),
            pixel_origin,
            tile_width_px: self.tile_width_px(),
            tile_height_px: self.tile_height_px(),
            view_rects: self.view_rects(pixel_origin),
        }
    }
}

impl ViewRig {
    /// Describes all views of the rig, without a quilt layout.
    #[must_use]
    pub fn describe(&self, clip_depth: ClipDepthRange) -> ViewSetDescription {
        ViewSetDescription {
            format_version: VIEW_SET_FORMAT_VERSION,
            clip_depth,
            params: *self.params(),
            focal_plane_center: self.focal_plane_center(),
            focal_plane_half_size_m: self.focal_plane_half_size_m(),
            observer_zone_edges_rad: self.observer_zone_edges_rad(),
            views: self.views(clip_depth),
            quilt: None,
        }
    }
}

impl ViewSetDescription {
    /// Attaches a quilt layout to the description.
    ///
    /// # Errors
    ///
    /// Fails if the layout was built for a different number of views.
    pub fn with_quilt(
        mut self,
        layout: &QuiltLayout,
        pixel_origin: PixelOrigin,
    ) -> Result<Self, DescriptionError> {
        if layout.view_count() != self.params.view_count {
            return Err(DescriptionError::ViewCountMismatch {
                rig_views: self.params.view_count,
                quilt_views: layout.view_count(),
            });
        }
        self.quilt = Some(layout.describe(pixel_origin));
        Ok(self)
    }
}
