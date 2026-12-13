//! Serialisable description of a view set, meant to be sent to the components
//! that draw (a display driver adapter, the web simulator).
//!
//! Its JSON form is the `view-set-description` contract
//! (`contracts/jsonschema/view-set-description.schema.json` and section 9 of
//! `contracts/specs/ws-protocol.md`).
//!
//! - Everything [`ViewRig::describe`] and [`ViewSetDescription::with_quilt`]
//!   produce is valid against that contract.
//! - Deserialising a [`ViewSetDescription`] is strict: unknown or missing
//!   members are rejected and the result is checked with
//!   [`ViewSetDescription::validate`] before it is returned. Numbers are
//!   judged after their conversion to `f32`, so a decimal within half an
//!   `f32` step of a bound can get a verdict different from the schema's.
//! - The fields are public, so a description can also be assembled or edited
//!   by hand; call [`ViewSetDescription::validate`] on such a value before
//!   trusting or sending it.

use glam::{Mat4, Vec2, Vec3};
use serde::{Deserialize, Deserializer, Serialize};

use crate::error::DescriptionError;
use crate::quilt::{PixelOrigin, QuiltLayout, QuiltParams, TileRect};
use crate::rig::{ClipDepthRange, ViewCamera, ViewRig, ViewRigParams};
use crate::MAX_COORDINATE_M;

/// Value of [`ViewSetDescription::format_version`] written by this crate.
pub const VIEW_SET_FORMAT_VERSION: u32 = 1;

/// Quilt layout resolved to one rectangle per view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
/// `[x, y, z, w]`. `quilt` is always written (`null` without a quilt).
///
/// Deserialising validates: see [`Self::validate`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "WireViewSetDescription")]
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

/// JSON shape of [`ViewSetDescription`] before validation: every member is
/// required (`quilt` may be `null` but not absent) and no other is accepted.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireViewSetDescription {
    format_version: u32,
    clip_depth: ClipDepthRange,
    params: ViewRigParams,
    focal_plane_center: Vec3,
    focal_plane_half_size_m: Vec2,
    observer_zone_edges_rad: Vec<f32>,
    views: Vec<ViewCamera>,
    // With `deserialize_with`, serde does not default a missing `Option`
    // member to `None`: the key must be present.
    #[serde(deserialize_with = "required_nullable")]
    quilt: Option<QuiltDescription>,
}

fn required_nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

impl TryFrom<WireViewSetDescription> for ViewSetDescription {
    type Error = DescriptionError;

    fn try_from(wire: WireViewSetDescription) -> Result<Self, Self::Error> {
        let description = Self {
            format_version: wire.format_version,
            clip_depth: wire.clip_depth,
            params: wire.params,
            focal_plane_center: wire.focal_plane_center,
            focal_plane_half_size_m: wire.focal_plane_half_size_m,
            observer_zone_edges_rad: wire.observer_zone_edges_rad,
            views: wire.views,
            quilt: wire.quilt,
        };
        description.validate()?;
        Ok(description)
    }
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

    /// Checks the description against the `view-set-description` contract:
    /// the value ranges of the JSON schema and the constraints the schema
    /// cannot express (section 9 of `contracts/specs/ws-protocol.md`).
    ///
    /// It checks that the document is well formed, not that the matrices are
    /// the ones this crate would compute from `params`; a consumer that needs
    /// that guarantee rebuilds the geometry with [`ViewRig::new`] and
    /// [`QuiltLayout::new`] from the embedded parameters.
    ///
    /// # Errors
    ///
    /// Returns the first violated constraint:
    ///
    /// - `format_version` is not [`VIEW_SET_FORMAT_VERSION`];
    /// - `params` is rejected by [`ViewRig::new`];
    /// - the focal plane window is non-finite, empty or outside
    ///   `±MAX_COORDINATE_M`;
    /// - `observer_zone_edges_rad` does not hold `view_count + 1`
    ///   non-decreasing angles from `-view_cone_rad / 2` to
    ///   `+view_cone_rad / 2`;
    /// - `views` does not hold `view_count` cameras with `index` equal to
    ///   their position, finite offsets and matrices, and angles within
    ///   `±pi/2`;
    /// - the quilt parameters are rejected by [`QuiltLayout::new`], the quilt
    ///   holds a different number of views than the rig, or the tile size or
    ///   the rectangles are not the ones of that layout.
    pub fn validate(&self) -> Result<(), DescriptionError> {
        if self.format_version != VIEW_SET_FORMAT_VERSION {
            return Err(DescriptionError::UnsupportedFormatVersion {
                got: self.format_version,
                expected: VIEW_SET_FORMAT_VERSION,
            });
        }
        // Value ranges of every parameter, `near < far` and
        // `near <= focal distance <= far`.
        ViewRig::new(self.params).map_err(DescriptionError::InvalidRigParams)?;
        let view_count = self.params.view_count as usize;

        if !self.focal_plane_center.is_finite()
            || self.focal_plane_center.abs().max_element() > MAX_COORDINATE_M
        {
            return Err(inconsistent(
                "focal_plane_center",
                "has a non-finite or out-of-range component",
            ));
        }
        let half_size = self.focal_plane_half_size_m;
        if !half_size.is_finite() || half_size.x <= 0.0 || half_size.y <= 0.0 {
            return Err(inconsistent(
                "focal_plane_half_size_m",
                "must hold two finite numbers greater than zero",
            ));
        }

        let edges = &self.observer_zone_edges_rad;
        if edges.len() != view_count + 1 {
            return Err(inconsistent(
                "observer_zone_edges_rad",
                "must hold view_count + 1 entries",
            ));
        }
        // A NaN fails both comparisons.
        if !edges.windows(2).all(|pair| pair[0] <= pair[1]) {
            return Err(inconsistent(
                "observer_zone_edges_rad",
                "must be non-decreasing",
            ));
        }
        // Halving is exact in f32 (`ViewRig::new` rejected the odd subnormal
        // cones for which it is not), so the comparison is exact too.
        let half_cone = self.params.view_cone_rad / 2.0;
        if edges[0] != -half_cone || edges[view_count] != half_cone {
            return Err(inconsistent(
                "observer_zone_edges_rad",
                "must start at -view_cone_rad / 2 and end at +view_cone_rad / 2",
            ));
        }

        if self.views.len() != view_count {
            return Err(inconsistent("views", "must hold view_count entries"));
        }
        for (position, view) in self.views.iter().enumerate() {
            if view.index as usize != position {
                return Err(inconsistent(
                    "views[].index",
                    "must equal the position of the entry",
                ));
            }
            if !view.offset_m.is_finite() {
                return Err(inconsistent("views[].offset_m", "must be finite"));
            }
            if view.angle_rad.is_nan() || view.angle_rad.abs() > std::f32::consts::FRAC_PI_2 {
                return Err(inconsistent(
                    "views[].angle_rad",
                    "must be within [-pi/2, pi/2]",
                ));
            }
            for (field, matrix) in [
                ("views[].view", &view.view),
                ("views[].projection", &view.projection),
            ] {
                if !Mat4::is_finite(matrix) {
                    return Err(inconsistent(field, "must hold 16 finite numbers"));
                }
            }
        }

        if let Some(quilt) = &self.quilt {
            let layout =
                QuiltLayout::new(quilt.params).map_err(DescriptionError::InvalidQuiltParams)?;
            if layout.view_count() != self.params.view_count {
                return Err(DescriptionError::ViewCountMismatch {
                    rig_views: self.params.view_count,
                    quilt_views: layout.view_count(),
                });
            }
            if quilt.tile_width_px != layout.tile_width_px()
                || quilt.tile_height_px != layout.tile_height_px()
            {
                return Err(inconsistent(
                    "quilt.tile_width_px / quilt.tile_height_px",
                    "must be width_px / columns and height_px / rows",
                ));
            }
            // Same count, same size and the position given by the fill order
            // and the pixel origin: the rectangles of the layout itself.
            if quilt.view_rects != layout.view_rects(quilt.pixel_origin) {
                return Err(inconsistent(
                    "quilt.view_rects",
                    "must be the rectangles of the layout, one per view",
                ));
            }
        }
        Ok(())
    }
}

fn inconsistent(field: &'static str, problem: &'static str) -> DescriptionError {
    DescriptionError::Inconsistent { field, problem }
}
