//! Shared helpers for the integration tests.
//!
//! - [`Reference`]: the rig geometry rebuilt in `f64` straight from the
//!   parameters, without using any matrix produced by the crate.
//! - [`ndc_bound`] and friends: first-order rounding-error bounds that justify
//!   every tolerance used by the geometric tests.
//!
//! # Where the tolerances come from
//!
//! The crate evaluates each matrix entry in `f64` and rounds it once to
//! `f32`, so an entry `m` is stored as `m (1 + e)` with `|e| <= U = 2^-24`
//! (the `f64` noise, about `1e-16`, is absorbed by [`SAFETY`]). The tests
//! multiply those stored matrices in `f64`, so no further error of that size
//! is added. Propagating `U` to first order through
//! `ndc = (P V p).xyz / (P V p).w` gives:
//!
//! - eye coordinates: every component of `V p` is off by at most
//!   `de = U (|p| + |C| + |s|)`, because the rows of the rotation are unit
//!   vectors and the translation is bounded by `|C| + |s|` (`C` rig centre,
//!   `s` lateral offset of the view);
//! - clip `x = m00 ex + m02 ez`, with `m00 = d / w`, `|m02| = |s| / w`:
//!   off by at most `U (m00 |ex| + |m02| depth) + (m00 + |m02|) de`;
//! - clip `y = m11 ey`: off by at most `U m11 |ey| + m11 de`;
//! - clip `z = A ez + B`: off by at most `U (|A| depth + |B|) + |A| de`;
//! - clip `w = -ez` (the entry `-1` is exact): off by at most `de`;
//! - the division adds `|ndc| de / depth`.
//!
//! [`SAFETY`] covers the neglected second-order terms.

// Each test binary uses a different subset of these helpers.
#![allow(dead_code)]

use glam::{DMat4, DVec3, DVec4, Quat, Vec3};
use starkpel_lightfield::{
    ClipDepthRange, RigPose, ViewCamera, ViewPlacement, ViewRigParams, ViewSpacing,
};

/// Unit roundoff of `f32` (half the machine epsilon).
pub const U: f64 = f32::EPSILON as f64 / 2.0;

/// Factor applied to every first-order bound.
pub const SAFETY: f64 = 4.0;

/// Both depth conventions.
pub const CLIP_RANGES: [ClipDepthRange; 2] =
    [ClipDepthRange::NegativeOneToOne, ClipDepthRange::ZeroToOne];

/// The four combinations of spacing and placement.
pub const DISTRIBUTIONS: [(ViewSpacing, ViewPlacement); 4] = [
    (ViewSpacing::EqualAngle, ViewPlacement::EdgeAligned),
    (ViewSpacing::EqualAngle, ViewPlacement::ZoneCentered),
    (ViewSpacing::EqualOffset, ViewPlacement::EdgeAligned),
    (ViewSpacing::EqualOffset, ViewPlacement::ZoneCentered),
];

/// A table-top configuration used as the starting point of most tests: the
/// rig is off the world axes and tilted, so no matrix entry is trivially zero.
pub fn base_params() -> ViewRigParams {
    let eye = Vec3::new(0.15, 0.55, 0.70);
    let target = Vec3::new(-0.05, 0.10, 0.02);
    ViewRigParams {
        view_count: 9,
        view_cone_rad: 40.0_f32.to_radians(),
        focal_distance_m: (target - eye).length(),
        vertical_fov_rad: 22.0_f32.to_radians(),
        aspect_ratio: 16.0 / 9.0,
        near_m: 0.3,
        far_m: 3.0,
        center_pose: RigPose::look_at(eye, target, Vec3::Y).expect("valid look_at"),
        spacing: ViewSpacing::EqualAngle,
        placement: ViewPlacement::EdgeAligned,
    }
}

/// Same as [`base_params`] with a pose given directly as position and
/// (deliberately non-normalised) quaternion.
pub fn rolled_params() -> ViewRigParams {
    let unit = Quat::from_euler(glam::EulerRot::YXZ, 0.7, -0.4, 0.25);
    ViewRigParams {
        center_pose: RigPose {
            position: Vec3::new(-0.4, 0.9, 0.3),
            orientation: Quat::from_xyzw(unit.x * 3.0, unit.y * 3.0, unit.z * 3.0, unit.w * 3.0),
        },
        ..base_params()
    }
}

/// Rig geometry in `f64`, derived only from the parameters.
#[derive(Debug, Clone, Copy)]
pub struct Reference {
    pub position: DVec3,
    pub right: DVec3,
    pub up: DVec3,
    pub back: DVec3,
    /// Focal distance.
    pub d: f64,
    /// Half width of the focal plane window.
    pub half_w: f64,
    /// Half height of the focal plane window.
    pub half_h: f64,
    pub near: f64,
    pub far: f64,
}

impl Reference {
    pub fn from_params(params: &ViewRigParams) -> Self {
        let q = params.center_pose.orientation.as_dquat().normalize();
        let d = f64::from(params.focal_distance_m);
        let half_h = d * (f64::from(params.vertical_fov_rad) / 2.0).tan();
        Self {
            position: params.center_pose.position.as_dvec3(),
            right: q * DVec3::X,
            up: q * DVec3::Y,
            back: q * DVec3::Z,
            d,
            half_w: f64::from(params.aspect_ratio) * half_h,
            half_h,
            near: f64::from(params.near_m),
            far: f64::from(params.far_m),
        }
    }

    /// World position of the point with rig coordinates `(x, y, -depth)`.
    pub fn rig_point(&self, x: f64, y: f64, depth: f64) -> DVec3 {
        self.position + self.right * x + self.up * y - self.back * depth
    }

    /// World position of the eye displaced `offset` along the right axis.
    pub fn eye(&self, offset: f64) -> DVec3 {
        self.position + self.right * offset
    }

    /// World position of the centre of the focal plane window.
    pub fn focal_center(&self) -> DVec3 {
        self.position - self.back * self.d
    }

    /// Pinhole image of `world` seen from `eye` on the focal plane window, in
    /// window coordinates (`[-1, 1]` across the window). Pure ray/plane
    /// intersection; no matrices involved.
    pub fn window_coordinates(&self, eye: DVec3, world: DVec3) -> (f64, f64) {
        let center = self.focal_center();
        let direction = world - eye;
        let t = (center - eye).dot(self.back) / direction.dot(self.back);
        let hit = eye + direction * t - center;
        (
            hit.dot(self.right) / self.half_w,
            hit.dot(self.up) / self.half_h,
        )
    }
}

/// Lateral offsets implied by the documented distribution, written
/// independently of the crate (normalised position `t` in `[0, 1]`).
pub fn expected_offsets(params: &ViewRigParams) -> Vec<f64> {
    let n = params.view_count;
    let half = f64::from(params.view_cone_rad) / 2.0;
    let d = f64::from(params.focal_distance_m);
    (0..n)
        .map(|i| {
            let t = match params.placement {
                ViewPlacement::EdgeAligned if n == 1 => 0.5,
                ViewPlacement::EdgeAligned => f64::from(i) / f64::from(n - 1),
                ViewPlacement::ZoneCentered => (f64::from(i) + 0.5) / f64::from(n),
            };
            match params.spacing {
                ViewSpacing::EqualAngle => d * (-half + t * 2.0 * half).tan(),
                ViewSpacing::EqualOffset => d * half.tan() * (2.0 * t - 1.0),
            }
        })
        .collect()
}

/// Clip-space image of `world`, multiplying the stored `f32` matrices in `f64`.
pub fn clip(view: &ViewCamera, world: DVec3) -> DVec4 {
    view.projection.as_dmat4() * (view.view.as_dmat4() * world.extend(1.0))
}

/// Normalised device coordinates of `world`.
pub fn ndc(view: &ViewCamera, world: DVec3) -> DVec3 {
    let clip = clip(view, world);
    clip.truncate() / clip.w
}

/// `projection * view` in `f64`.
pub fn view_projection(view: &ViewCamera) -> DMat4 {
    view.projection.as_dmat4() * view.view.as_dmat4()
}

/// Exact depth of normalised device coordinates at eye-space `depth`.
pub fn exact_ndc_depth(reference: &Reference, depth: f64, clip_depth: ClipDepthRange) -> f64 {
    let (a, b) = depth_magnitudes(reference, clip_depth);
    a - b / depth
}

/// `(|A|, |B|)` of `z_clip = A z_eye + B`, i.e. `z_ndc = |A| - |B| / depth`.
fn depth_magnitudes(reference: &Reference, clip_depth: ClipDepthRange) -> (f64, f64) {
    let (near, far) = (reference.near, reference.far);
    match clip_depth {
        ClipDepthRange::NegativeOneToOne => {
            ((far + near) / (far - near), 2.0 * far * near / (far - near))
        }
        ClipDepthRange::ZeroToOne => (far / (far - near), far * near / (far - near)),
    }
}

/// First-order bounds on `|ndc - exact ndc|` for one view (module docs).
#[derive(Debug, Clone, Copy)]
pub struct NdcBound {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// Bound on the eye-space error of `world` in the view at `offset`.
pub fn eye_bound(reference: &Reference, world: DVec3, offset: f64) -> f64 {
    U * (world.length() + reference.position.length() + offset.abs())
}

pub fn ndc_bound(
    reference: &Reference,
    world: DVec3,
    offset: f64,
    clip_depth: ClipDepthRange,
) -> NdcBound {
    let rel = world - reference.eye(offset);
    let ex = rel.dot(reference.right);
    let ey = rel.dot(reference.up);
    let depth = -rel.dot(reference.back);
    assert!(depth > 0.0, "test point must be in front of the eye");

    let de = eye_bound(reference, world, offset);
    let m00 = reference.d / reference.half_w;
    let m11 = reference.d / reference.half_h;
    let m02 = offset.abs() / reference.half_w;
    let (a, b) = depth_magnitudes(reference, clip_depth);

    let x_ndc = (m00 * ex + offset / reference.half_w * depth) / depth;
    let y_ndc = m11 * ey / depth;
    let z_ndc = a - b / depth;

    let dx_clip = U * (m00 * ex.abs() + m02 * depth) + (m00 + m02) * de;
    let dy_clip = U * m11 * ey.abs() + m11 * de;
    let dz_clip = U * (a * depth + b) + a * de;

    NdcBound {
        x: (dx_clip + x_ndc.abs() * de) / depth,
        y: (dy_clip + y_ndc.abs() * de) / depth,
        z: (dz_clip + z_ndc.abs() * de) / depth,
    }
}

/// Asserts `|actual - expected| <= tolerance` with a readable message.
#[track_caller]
pub fn assert_close(actual: f64, expected: f64, tolerance: f64, what: &str) {
    assert!(
        actual.is_finite() && (actual - expected).abs() <= tolerance,
        "{what}: got {actual:e}, expected {expected:e}, |diff| {:e} > tolerance {tolerance:e}",
        (actual - expected).abs()
    );
}
