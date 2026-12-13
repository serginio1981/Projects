//! Multi-view camera rig with off-axis (sheared-frustum) cameras that share
//! one focal plane.
//!
//! All cameras have the same orientation. View `i` is translated by a signed
//! lateral offset `s_i` along the rig's right axis and its frustum is sheared
//! so that the focal-plane window stays fixed on screen. The derivation of the
//! matrices is written out in the crate README and is checked by the
//! integration tests against constructions that do not use these matrices
//! (ray/plane intersection and a conventional symmetric perspective).
//!
//! Every quantity is evaluated in `f64` and rounded once to `f32` on output.

use std::f64::consts::FRAC_PI_2;

use glam::{DMat3, DMat4, DQuat, DVec3, DVec4, Mat4, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::error::RigError;
use crate::{MAX_COORDINATE_M, MAX_VIEW_COUNT};

/// Smallest accepted sine of the angle between the viewing direction and the
/// up hint in [`RigPose::look_at`]. Implementation guard against an
/// ill-conditioned basis; it is not a property of any display.
const LOOK_AT_MIN_UP_SINE: f64 = 1.0e-6;

/// Pose of the rig centre (the central eye) in world space.
///
/// Rig space is right-handed: `+X` right, `+Y` up, viewing direction `-Z`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RigPose {
    /// World-space position of the rig centre, in metres. All eyes lie on the
    /// line through this point along the rig's right axis.
    pub position: Vec3,
    /// Rotation from rig space to world space. It does not need to be
    /// normalised (it is normalised internally) but it must be non-zero.
    pub orientation: Quat,
}

impl RigPose {
    /// Pose at the world origin looking along world `-Z` with world `+Y` up.
    pub const IDENTITY: Self = Self {
        position: Vec3::ZERO,
        orientation: Quat::IDENTITY,
    };

    /// Builds the pose of a rig placed at `position` that looks at `target`.
    ///
    /// `up_hint` selects the roll: the rig's up axis is the component of
    /// `up_hint` perpendicular to the viewing direction. The distance between
    /// `position` and `target` is *not* stored; pass it as
    /// [`ViewRigParams::focal_distance_m`] if `target` is meant to be the
    /// centre of the focal plane.
    ///
    /// # Errors
    ///
    /// Fails if any input is non-finite, if `position == target`, or if
    /// `up_hint` is zero or within about `1e-6` rad of the viewing direction.
    pub fn look_at(position: Vec3, target: Vec3, up_hint: Vec3) -> Result<Self, RigError> {
        for (name, value) in [
            ("position", position),
            ("target", target),
            ("up_hint", up_hint),
        ] {
            if !value.is_finite() {
                return Err(RigError::NonFinite { name });
            }
        }
        let to_target = target.as_dvec3() - position.as_dvec3();
        let distance = to_target.length();
        if distance == 0.0 {
            return Err(RigError::LookAtCoincidentPoints);
        }
        let forward = to_target / distance;
        let up = up_hint.as_dvec3();
        let up_length = up.length();
        if up_length == 0.0 {
            return Err(RigError::LookAtDegenerateUp);
        }
        let right = forward.cross(up / up_length);
        let sine = right.length();
        if sine < LOOK_AT_MIN_UP_SINE {
            return Err(RigError::LookAtDegenerateUp);
        }
        let right = right / sine;
        let true_up = right.cross(forward);
        let orientation = DQuat::from_mat3(&DMat3::from_cols(right, true_up, -forward));
        Ok(Self {
            position,
            orientation: Quat::from_xyzw(
                to_f32(orientation.x),
                to_f32(orientation.y),
                to_f32(orientation.z),
                to_f32(orientation.w),
            ),
        })
    }
}

/// How the views are spaced inside the view cone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewSpacing {
    /// Consecutive views are separated by equal angles as seen from the
    /// centre of the focal plane.
    #[default]
    EqualAngle,
    /// Consecutive views are separated by equal lateral offsets along the
    /// camera baseline (equal steps of the tangent of the angle).
    EqualOffset,
}

/// Where the views sit relative to the edges of the view cone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewPlacement {
    /// The first and the last view sit exactly on the two edges of the cone.
    /// A single view sits at the centre.
    #[default]
    EdgeAligned,
    /// The cone is split into `view_count` equal zones (equal in the quantity
    /// selected by [`ViewSpacing`]) and each view sits at the centre of its
    /// zone, so the outermost views are half a step inside the cone edges.
    ZoneCentered,
}

/// Depth range of normalised device coordinates produced by the projection.
///
/// In both conventions `+X` is right and `+Y` is up in normalised device
/// coordinates, the near plane maps to the lower bound of the depth range and
/// the far plane to the upper bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipDepthRange {
    /// Near plane at `-1`, far plane at `+1`.
    NegativeOneToOne,
    /// Near plane at `0`, far plane at `1`.
    ZeroToOne,
}

/// Parameters of a multi-view rig. Plain data; validated by [`ViewRig::new`].
///
/// Angles are in radians and lengths in metres.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewRigParams {
    /// Number of views, `1..=MAX_VIEW_COUNT`.
    pub view_count: u32,
    /// Total horizontal angular aperture of the view cone, measured at the
    /// centre of the focal plane. Must be in `(0, pi)`.
    pub view_cone_rad: f32,
    /// Distance from the rig centre to the focal (convergence) plane along
    /// the viewing direction. Must be positive and within `[near_m, far_m]`.
    pub focal_distance_m: f32,
    /// Vertical field of view of every view. Must be in `(0, pi)`.
    pub vertical_fov_rad: f32,
    /// Width divided by height of the focal-plane window. Must be positive.
    pub aspect_ratio: f32,
    /// Distance to the near clipping plane. Must be positive.
    pub near_m: f32,
    /// Distance to the far clipping plane. Must be greater than `near_m`.
    pub far_m: f32,
    /// Pose of the rig centre; it looks at the centre of the focal plane.
    /// Every component of the position, and of the resulting focal plane
    /// centre, must be within `±MAX_COORDINATE_M`.
    pub center_pose: RigPose,
    /// Spacing of the views inside the cone. Required when deserialising, as
    /// in the `view-set-description` contract; [`ViewSpacing::default`] is
    /// only a convenience for code that builds parameters.
    pub spacing: ViewSpacing,
    /// Placement of the views relative to the cone edges. Required when
    /// deserialising, like `spacing`.
    pub placement: ViewPlacement,
}

/// One camera of the rig.
///
/// A world-space point `p` maps to clip space as
/// `projection * view * p.extend(1.0)` (column vectors, column-major storage).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewCamera {
    /// Index of the view, `0..view_count`. Index 0 is the view with the most
    /// negative offset (leftmost eye when facing the focal plane).
    pub index: u32,
    /// Signed lateral offset of the eye along the rig's right axis, in metres.
    pub offset_m: f32,
    /// Horizontal angle of the eye as seen from the centre of the focal
    /// plane, `atan(offset / focal_distance)`, in radians.
    pub angle_rad: f32,
    /// World-to-eye matrix. Right-handed eye space looking along `-Z`.
    pub view: Mat4,
    /// Eye-to-clip matrix (asymmetric frustum).
    pub projection: Mat4,
}

/// Quantities derived from validated parameters, kept in `f64`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Geometry {
    position: DVec3,
    right: DVec3,
    up: DVec3,
    back: DVec3,
    /// Translation column of the central view matrix.
    center_translation: DVec3,
    focal_distance: f64,
    near: f64,
    far: f64,
    half_cone: f64,
    tan_half_cone: f64,
    tan_half_fov: f64,
    aspect: f64,
    half_width: f64,
    half_height: f64,
}

/// A validated multi-view camera rig.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewRig {
    params: ViewRigParams,
    geometry: Geometry,
}

impl ViewRig {
    /// Validates `params` and builds the rig.
    ///
    /// # Errors
    ///
    /// Returns the first violated constraint: view count out of range,
    /// non-finite input, rig position outside `±MAX_COORDINATE_M`, angle out
    /// of range, non-positive length or ratio, `near_m >= far_m`, focal plane
    /// outside `[near_m, far_m]`, zero quaternion, a derived value that
    /// cannot be stored as `f32` (overflow, collapse to zero, or neighbouring
    /// views that become indistinguishable), or a focal plane centre outside
    /// `±MAX_COORDINATE_M`.
    pub fn new(params: ViewRigParams) -> Result<Self, RigError> {
        if params.view_count == 0 || params.view_count > MAX_VIEW_COUNT {
            return Err(RigError::ViewCountOutOfRange {
                got: params.view_count,
                max: MAX_VIEW_COUNT,
            });
        }
        for (name, value) in [
            ("view_cone_rad", params.view_cone_rad),
            ("focal_distance_m", params.focal_distance_m),
            ("vertical_fov_rad", params.vertical_fov_rad),
            ("aspect_ratio", params.aspect_ratio),
            ("near_m", params.near_m),
            ("far_m", params.far_m),
        ] {
            if !value.is_finite() {
                return Err(RigError::NonFinite { name });
            }
        }
        if !params.center_pose.position.is_finite() {
            return Err(RigError::NonFinite {
                name: "center_pose.position",
            });
        }
        if !params.center_pose.orientation.is_finite() {
            return Err(RigError::NonFinite {
                name: "center_pose.orientation",
            });
        }
        // Bound of the contract's `vec3`; see `MAX_COORDINATE_M`.
        if params.center_pose.position.abs().max_element() > MAX_COORDINATE_M {
            return Err(RigError::PositionOutOfRange {
                limit_m: MAX_COORDINATE_M,
            });
        }

        // Half angles are compared in f64 so that the f32 nearest to pi (which
        // is slightly larger than pi) is rejected and the tangents are finite.
        let half_cone = f64::from(params.view_cone_rad) / 2.0;
        if half_cone <= 0.0 || half_cone >= FRAC_PI_2 {
            return Err(RigError::ViewConeOutOfRange {
                got: params.view_cone_rad,
            });
        }
        let half_fov = f64::from(params.vertical_fov_rad) / 2.0;
        if half_fov <= 0.0 || half_fov >= FRAC_PI_2 {
            return Err(RigError::VerticalFovOutOfRange {
                got: params.vertical_fov_rad,
            });
        }
        if params.aspect_ratio <= 0.0 {
            return Err(RigError::AspectRatioNotPositive {
                got: params.aspect_ratio,
            });
        }
        if params.focal_distance_m <= 0.0 {
            return Err(RigError::FocalDistanceNotPositive {
                got: params.focal_distance_m,
            });
        }
        if params.near_m <= 0.0 {
            return Err(RigError::NearNotPositive { got: params.near_m });
        }
        if params.near_m >= params.far_m {
            return Err(RigError::NearNotLessThanFar {
                near_m: params.near_m,
                far_m: params.far_m,
            });
        }
        if params.focal_distance_m < params.near_m || params.focal_distance_m > params.far_m {
            return Err(RigError::FocalPlaneOutsideDepthRange {
                focal_distance_m: params.focal_distance_m,
                near_m: params.near_m,
                far_m: params.far_m,
            });
        }

        // Any non-zero quaternion encodes a rotation once normalised. The
        // squares of finite f32 components neither overflow nor underflow in
        // f64, so the norm is zero only for the zero quaternion.
        let q = params.center_pose.orientation;
        let (qx, qy, qz, qw) = (
            f64::from(q.x),
            f64::from(q.y),
            f64::from(q.z),
            f64::from(q.w),
        );
        let norm = (qx * qx + qy * qy + qz * qz + qw * qw).sqrt();
        if norm == 0.0 {
            return Err(RigError::ZeroOrientation);
        }
        let basis = DMat3::from_quat(DQuat::from_xyzw(
            qx / norm,
            qy / norm,
            qz / norm,
            qw / norm,
        ));
        let (right, up, back) = (basis.x_axis, basis.y_axis, basis.z_axis);
        let position = params.center_pose.position.as_dvec3();

        let focal_distance = f64::from(params.focal_distance_m);
        let aspect = f64::from(params.aspect_ratio);
        let tan_half_fov = half_fov.tan();
        let half_height = focal_distance * tan_half_fov;
        let geometry = Geometry {
            position,
            right,
            up,
            back,
            // `0.0 - x` instead of `-x` keeps exact zeros positive.
            center_translation: DVec3::ZERO
                - DVec3::new(right.dot(position), up.dot(position), back.dot(position)),
            focal_distance,
            near: f64::from(params.near_m),
            far: f64::from(params.far_m),
            half_cone,
            tan_half_cone: half_cone.tan(),
            tan_half_fov,
            aspect,
            half_width: aspect * half_height,
            half_height,
        };
        let rig = Self { params, geometry };
        rig.check_representable()?;
        // Checked on the value that is reported and serialised (f32).
        if rig.focal_plane_center().abs().max_element() > MAX_COORDINATE_M {
            return Err(RigError::FocalPlaneCenterOutOfRange {
                limit_m: MAX_COORDINATE_M,
            });
        }
        Ok(rig)
    }

    /// The parameters this rig was built from.
    #[must_use]
    pub fn params(&self) -> &ViewRigParams {
        &self.params
    }

    /// Number of views.
    #[must_use]
    pub fn view_count(&self) -> u32 {
        self.params.view_count
    }

    /// World-space centre of the focal plane window.
    #[must_use]
    pub fn focal_plane_center(&self) -> Vec3 {
        let g = &self.geometry;
        let center = g.position - g.back * g.focal_distance;
        Vec3::new(to_f32(center.x), to_f32(center.y), to_f32(center.z))
    }

    /// Half width and half height of the focal plane window, in metres.
    ///
    /// The window is the rectangle of the focal plane that every view maps
    /// exactly onto the full `[-1, 1] x [-1, 1]` range of normalised device
    /// coordinates.
    #[must_use]
    pub fn focal_plane_half_size_m(&self) -> Vec2 {
        Vec2::new(
            to_f32(self.geometry.half_width),
            to_f32(self.geometry.half_height),
        )
    }

    /// Camera of view `index`, or `None` if `index >= view_count`.
    #[must_use]
    pub fn view(&self, index: u32, clip_depth: ClipDepthRange) -> Option<ViewCamera> {
        (index < self.params.view_count).then(|| self.build_view(index, clip_depth))
    }

    /// Cameras of all views, ordered by index.
    #[must_use]
    pub fn views(&self, clip_depth: ClipDepthRange) -> Vec<ViewCamera> {
        (0..self.params.view_count)
            .map(|index| self.build_view(index, clip_depth))
            .collect()
    }

    /// Index of the view assigned to an observer seen from the centre of the
    /// focal plane at horizontal angle `angle_rad` from the display axis.
    ///
    /// The angle is positive towards the rig's right axis, i.e. an observer
    /// standing where the eye of view `i` is has the angle
    /// `atan(offset_i / focal_distance)`. The observer gets the view whose
    /// eye is nearest in the quantity selected by [`ViewSpacing`] (angle or
    /// tangent of the angle); an exact tie resolves to the higher index.
    ///
    /// Returns `None` if the angle is NaN or outside the closed cone
    /// `[-view_cone_rad / 2, +view_cone_rad / 2]`.
    #[must_use]
    pub fn view_for_observer_angle(&self, angle_rad: f32) -> Option<u32> {
        let g = &self.geometry;
        let angle = f64::from(angle_rad);
        if angle.is_nan() || angle.abs() > g.half_cone {
            return None;
        }
        // Position inside the cone as a fraction in [-1, 1].
        let fraction = match self.params.spacing {
            ViewSpacing::EqualAngle => angle / g.half_cone,
            ViewSpacing::EqualOffset => angle.tan() / g.tan_half_cone,
        };
        // In the coordinate `u = fraction * denominator` the eyes sit at the
        // integers `2 i - (n - 1)` and the boundary between views `i - 1` and
        // `i` at the integer `2 i - n`.
        let u = fraction * self.fraction_denominator();
        let count = i64::from(self.params.view_count);
        // First guess: round to the nearest eye. The sum can absorb a tiny
        // `u` (an angle of -1e-30 rad would land on the boundary itself), so
        // the guess may be one view off.
        let guess = ((u + (count - 1) as f64) / 2.0 + 0.5).floor();
        // The clamp keeps the value in 0..view_count, so the cast is exact.
        let mut nearest = guess.clamp(0.0, (count - 1) as f64) as i64;
        // Settle it against the boundaries of the guessed zone. These
        // comparisons are exact: `u` is compared with small integers. A value
        // on a boundary belongs to the higher view (ties resolve upwards).
        // The guess already rounds a boundary upwards and `>=` below would do
        // it again, so either one alone keeps the rule; the tie test fails
        // only if both are changed.
        if nearest > 0 && u < (2 * nearest - count) as f64 {
            nearest -= 1;
        } else if nearest < count - 1 && u >= (2 * (nearest + 1) - count) as f64 {
            nearest += 1;
        }
        // `nearest` is in 0..view_count, which fits in u32.
        Some(nearest as u32)
    }

    /// Boundaries of the observer zones, in radians: `view_count + 1`
    /// non-decreasing angles from `-view_cone_rad / 2` to `+view_cone_rad / 2`.
    ///
    /// View `i` is the one returned by [`Self::view_for_observer_angle`] for
    /// angles strictly between entries `i` and `i + 1`. With
    /// [`ViewPlacement::EdgeAligned`] the two outermost zones are half as
    /// wide as the others.
    #[must_use]
    pub fn observer_zone_edges_rad(&self) -> Vec<f32> {
        let g = &self.geometry;
        let count = i64::from(self.params.view_count);
        let denominator = self.fraction_denominator();
        (0..=count)
            .map(|edge| {
                if edge == 0 {
                    return -self.params.view_cone_rad / 2.0;
                }
                if edge == count {
                    return self.params.view_cone_rad / 2.0;
                }
                // Midpoint between eyes `edge - 1` and `edge`. The interior
                // edges only exist for two or more views, where the
                // denominator is at least 1.
                let fraction = ((2 * edge - count) as f64 / denominator).clamp(-1.0, 1.0);
                let angle = match self.params.spacing {
                    ViewSpacing::EqualAngle => fraction * g.half_cone,
                    ViewSpacing::EqualOffset => (fraction * g.tan_half_cone).atan(),
                };
                to_f32(angle)
            })
            .collect()
    }

    /// Denominator of the eye fractions: `n - 1` or `n`.
    fn fraction_denominator(&self) -> f64 {
        let count = f64::from(self.params.view_count);
        match self.params.placement {
            ViewPlacement::EdgeAligned => count - 1.0,
            ViewPlacement::ZoneCentered => count,
        }
    }

    /// Signed lateral offset of view `index`, in metres.
    fn offset(&self, index: u32) -> f64 {
        let g = &self.geometry;
        // `numerator` is antisymmetric about the rig centre, so the offsets
        // are too (exactly: the magnitude is computed from |fraction|).
        let numerator = 2 * i64::from(index) - (i64::from(self.params.view_count) - 1);
        if numerator == 0 {
            // Central view of an odd count, and the single-view rig.
            return 0.0;
        }
        // A non-zero numerator implies two or more views: denominator >= 1.
        let fraction = numerator as f64 / self.fraction_denominator();
        let magnitude = match self.params.spacing {
            ViewSpacing::EqualAngle => g.focal_distance * (fraction.abs() * g.half_cone).tan(),
            ViewSpacing::EqualOffset => g.focal_distance * fraction.abs() * g.tan_half_cone,
        };
        magnitude.copysign(fraction)
    }

    /// World-to-eye matrix of an eye displaced `offset` along the right axis.
    ///
    /// `V = T(-offset, 0, 0) * V_center`: same rotation for every view (no
    /// toe-in), only the x translation changes.
    fn view_matrix(&self, offset: f64) -> DMat4 {
        let g = &self.geometry;
        let t = g.center_translation;
        DMat4::from_cols(
            DVec4::new(g.right.x, g.up.x, g.back.x, 0.0),
            DVec4::new(g.right.y, g.up.y, g.back.y, 0.0),
            DVec4::new(g.right.z, g.up.z, g.back.z, 0.0),
            DVec4::new(t.x - offset, t.y, t.z, 1.0),
        )
    }

    /// Eye-to-clip matrix of an eye displaced `offset` along the right axis.
    ///
    /// Symmetric perspective composed with the shear `x' = x - (offset / d) z`
    /// that brings the focal-plane window back in front of the displaced eye.
    fn projection_matrix(&self, offset: f64, clip_depth: ClipDepthRange) -> DMat4 {
        let g = &self.geometry;
        let x_scale = 1.0 / (g.aspect * g.tan_half_fov);
        let y_scale = 1.0 / g.tan_half_fov;
        let shear = 0.0 - offset / g.half_width;
        let (depth_scale, depth_offset) = self.depth_terms(clip_depth);
        DMat4::from_cols(
            DVec4::new(x_scale, 0.0, 0.0, 0.0),
            DVec4::new(0.0, y_scale, 0.0, 0.0),
            DVec4::new(shear, 0.0, depth_scale, -1.0),
            DVec4::new(0.0, 0.0, depth_offset, 0.0),
        )
    }

    /// Coefficients `(A, B)` of `z_clip = A z_eye + B` (with `w_clip = -z_eye`).
    fn depth_terms(&self, clip_depth: ClipDepthRange) -> (f64, f64) {
        let (near, far) = (self.geometry.near, self.geometry.far);
        let range = far - near;
        match clip_depth {
            ClipDepthRange::NegativeOneToOne => {
                (-(far + near) / range, -(2.0 * far * near) / range)
            }
            ClipDepthRange::ZeroToOne => (-far / range, -(far * near) / range),
        }
    }

    fn build_view(&self, index: u32, clip_depth: ClipDepthRange) -> ViewCamera {
        let offset = self.offset(index);
        ViewCamera {
            index,
            offset_m: to_f32(offset),
            angle_rad: to_f32((offset / self.geometry.focal_distance).atan()),
            view: to_mat4(self.view_matrix(offset)),
            projection: to_mat4(self.projection_matrix(offset, clip_depth)),
        }
    }

    /// Rejects parameter sets whose outputs overflow or degenerate in `f32`.
    ///
    /// Offsets grow monotonically with the index and every matrix entry is an
    /// affine function of the offset, so checking the two outermost views
    /// covers the matrices of all of them. The scalar outputs of every view
    /// are checked one by one.
    fn check_representable(&self) -> Result<(), RigError> {
        let not_representable = |quantity| Err(RigError::NotRepresentable { quantity });
        // The outer observer zone edges are `±view_cone_rad / 2` in f32.
        // Halving is exact except for an odd subnormal, which would make the
        // edges disagree with the cone (and round the smallest one to zero).
        if f64::from(self.params.view_cone_rad / 2.0) != self.geometry.half_cone {
            return not_representable("view cone half angle");
        }
        // Neighbouring eyes must stay distinct after rounding, so that the
        // index grows strictly with the offset. This only fails when the
        // offsets fall in the subnormal range of f32.
        let mut previous: Option<f32> = None;
        for index in 0..self.params.view_count {
            let offset = to_f32(self.offset(index));
            if previous.is_some_and(|previous| offset <= previous) {
                return not_representable("view offset");
            }
            previous = Some(offset);
        }
        let last = self.params.view_count - 1;
        for clip_depth in [ClipDepthRange::NegativeOneToOne, ClipDepthRange::ZeroToOne] {
            for index in [0, last] {
                let camera = self.build_view(index, clip_depth);
                if !camera.offset_m.is_finite() {
                    return not_representable("view offset");
                }
                // Guard only: with the position bounded by MAX_COORDINATE_M
                // the translation overflows only if the offset already did.
                if !camera.view.is_finite() {
                    return not_representable("view matrix");
                }
                let projection = camera.projection;
                if !projection.is_finite() {
                    return not_representable("projection matrix");
                }
                if projection.x_axis.x == 0.0 || projection.y_axis.y == 0.0 {
                    return not_representable("projection scale");
                }
                // Guard only: |B| = far * near / (far - near) (or twice that)
                // exceeds `near`, which is a positive f32, so it cannot
                // round to zero.
                if projection.w_axis.z == 0.0 {
                    return not_representable("projection depth offset");
                }
            }
        }
        if !self.focal_plane_center().is_finite() || !self.focal_plane_half_size_m().is_finite() {
            return not_representable("focal plane window");
        }
        let half_size = self.focal_plane_half_size_m();
        if half_size.x == 0.0 || half_size.y == 0.0 {
            return not_representable("focal plane window");
        }
        Ok(())
    }
}

/// Rounds to `f32`. Adding `0.0` after the rounding turns `-0.0` (an exact
/// negative zero, or a tiny negative value that underflowed) into `+0.0`, so
/// that serialised poses and matrices never contain negative zeros.
fn to_f32(value: f64) -> f32 {
    value as f32 + 0.0
}

/// Rounds a matrix to `f32` entry by entry with [`to_f32`].
fn to_mat4(matrix: DMat4) -> Mat4 {
    Mat4::from_cols_array(&matrix.to_cols_array().map(to_f32))
}
