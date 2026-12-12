//! Small geometric helpers shared by the edge crates (`specs/coordinate-frames.md`).
//!
//! Vector, quaternion and matrix arithmetic is `glam`'s; this module only adds what the
//! contracts define on top of it: conversion of contract quaternions (`[x, y, z, w]`,
//! renormalised, rejected below norm 0.5), the cut-plane sign convention, segments, and the
//! similarity transform `p' = translation + rotate(rotation, scale * p)`.

use glam::{DQuat, Mat4, Quat, Vec3};
use thiserror::Error;

use crate::common;

/// Minimum norm of a contract quaternion; below it the value is rejected instead of
/// renormalised (`specs/coordinate-frames.md`, section 3).
pub const MIN_QUATERNION_NORM: f32 = 0.5;

/// Errors of the geometric constructors.
#[derive(Debug, Clone, Copy, PartialEq, Error)]
pub enum MathError {
    /// A component is NaN or infinite.
    #[error("non-finite component")]
    NonFinite,
    /// The quaternion norm is below [`MIN_QUATERNION_NORM`].
    #[error("quaternion norm {0} is below 0.5")]
    QuaternionNorm(f32),
    /// The plane normal is too short to define a direction.
    #[error("plane normal has zero length")]
    ZeroNormal,
    /// The scale is not a finite number greater than zero.
    #[error("scale must be finite and greater than zero")]
    Scale,
}

/// Converts a contract quaternion `[x, y, z, w]` into a unit `glam` quaternion.
///
/// The value is renormalised; it is rejected if a component is not finite or the norm is below
/// 0.5, as the contract requires.
pub fn quat_from_contract(q: common::Quaternion) -> Result<Quat, MathError> {
    if q.iter().any(|c| !c.is_finite()) {
        return Err(MathError::NonFinite);
    }
    let raw = Quat::from_array(q);
    let norm = raw.length();
    if norm.is_nan() || norm < MIN_QUATERNION_NORM {
        return Err(MathError::QuaternionNorm(norm));
    }
    Ok(raw / norm)
}

/// Converts a `glam` quaternion into the contract form `[x, y, z, w]`.
///
/// Components are clamped to [-1, 1], the range of the contract: rounding can leave a
/// component of a unit quaternion one step above 1, and a receiver would refuse it.
#[must_use]
pub fn quat_to_contract(q: Quat) -> common::Quaternion {
    q.to_array().map(|component| component.clamp(-1.0, 1.0))
}

/// Spherical interpolation by the shortest arc, with a normalised result.
///
/// Computed in double precision: `glam`'s single-precision `slerp` uses a polynomial
/// approximation of `acos`, and the input-script contract asks different implementations to
/// agree within 1e-6 m. Both inputs must be unit quaternions.
#[must_use]
pub fn slerp_shortest(a: Quat, b: Quat, w: f32) -> Quat {
    slerp_shortest_f64(a.as_dquat(), b.as_dquat(), f64::from(w))
        .as_quat()
        .normalize()
}

/// Double-precision form of [`slerp_shortest`]; the inputs are renormalised first.
#[must_use]
pub fn slerp_shortest_f64(a: DQuat, b: DQuat, w: f64) -> DQuat {
    // `DQuat::slerp` flips the sign of `b` when the dot product is negative.
    a.normalize().slerp(b.normalize(), w).normalize()
}

/// An oriented plane: a point on it and a unit normal.
///
/// Sign convention of the cut plane: a point `p` is hidden when
/// `dot(p - point, normal) < 0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plane3 {
    point: Vec3,
    normal: Vec3,
}

impl Plane3 {
    /// Builds a plane; the normal is normalised and must not be (nearly) zero.
    pub fn new(point: Vec3, normal: Vec3) -> Result<Self, MathError> {
        if !point.is_finite() || !normal.is_finite() {
            return Err(MathError::NonFinite);
        }
        let normal = normal.try_normalize().ok_or(MathError::ZeroNormal)?;
        Ok(Self { point, normal })
    }

    /// Builds a plane from the contract DTO.
    pub fn from_contract(plane: &common::Plane) -> Result<Self, MathError> {
        Self::new(
            Vec3::from_array(plane.point),
            Vec3::from_array(plane.normal),
        )
    }

    /// The contract DTO of this plane.
    #[must_use]
    pub fn to_contract(&self) -> common::Plane {
        common::Plane {
            point: self.point.to_array(),
            normal: self.normal.to_array(),
        }
    }

    /// A point of the plane.
    #[must_use]
    pub fn point(&self) -> Vec3 {
        self.point
    }

    /// The unit normal.
    #[must_use]
    pub fn normal(&self) -> Vec3 {
        self.normal
    }

    /// `dot(p - point, normal)`: positive on the side the normal points to.
    #[must_use]
    pub fn signed_distance(&self, p: Vec3) -> f32 {
        (p - self.point).dot(self.normal)
    }

    /// Whether the cut plane hides `p` (strictly negative side).
    #[must_use]
    pub fn hides(&self, p: Vec3) -> bool {
        self.signed_distance(p) < 0.0
    }

    /// Orthogonal projection of `p` onto the plane.
    #[must_use]
    pub fn project(&self, p: Vec3) -> Vec3 {
        p - self.normal * self.signed_distance(p)
    }

    /// Where the segment crosses the plane, as the parameter `t` in [0, 1] of
    /// [`Segment3::point_at`]. `None` if both ends are strictly on the same side or the segment
    /// lies in the plane.
    #[must_use]
    pub fn intersect_segment(&self, segment: &Segment3) -> Option<f32> {
        let da = self.signed_distance(segment.a);
        let db = self.signed_distance(segment.b);
        if (da > 0.0 && db > 0.0) || (da < 0.0 && db < 0.0) {
            return None;
        }
        let denom = da - db;
        if denom == 0.0 {
            // Both distances are zero: the segment lies in the plane.
            return None;
        }
        Some((da / denom).clamp(0.0, 1.0))
    }
}

/// A line segment between two points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment3 {
    /// First end.
    pub a: Vec3,
    /// Second end.
    pub b: Vec3,
}

impl Segment3 {
    /// Builds a segment.
    #[must_use]
    pub const fn new(a: Vec3, b: Vec3) -> Self {
        Self { a, b }
    }

    /// Length in the units of the ends.
    #[must_use]
    pub fn length(&self) -> f32 {
        self.a.distance(self.b)
    }

    /// `a + t * (b - a)`.
    #[must_use]
    pub fn point_at(&self, t: f32) -> Vec3 {
        self.a + (self.b - self.a) * t
    }

    /// Parameter in [0, 1] of the point of the segment closest to `p`.
    #[must_use]
    pub fn closest_parameter(&self, p: Vec3) -> f32 {
        let d = self.b - self.a;
        let len2 = d.length_squared();
        if len2 <= f32::MIN_POSITIVE {
            return 0.0;
        }
        ((p - self.a).dot(d) / len2).clamp(0.0, 1.0)
    }

    /// The point of the segment closest to `p`.
    #[must_use]
    pub fn closest_point(&self, p: Vec3) -> Vec3 {
        self.point_at(self.closest_parameter(p))
    }

    /// Distance from `p` to the segment.
    #[must_use]
    pub fn distance_to_point(&self, p: Vec3) -> f32 {
        self.closest_point(p).distance(p)
    }

    /// Parameters `(s, t)` of the closest pair of points between `self` and `other`
    /// (`self.point_at(s)`, `other.point_at(t)`). Degenerate (zero-length) segments are treated
    /// as points.
    #[must_use]
    pub fn closest_parameters(&self, other: &Segment3) -> (f32, f32) {
        let d1 = self.b - self.a;
        let d2 = other.b - other.a;
        let r = self.a - other.a;
        let a = d1.length_squared();
        let e = d2.length_squared();
        let f = d2.dot(r);
        let tiny = f32::MIN_POSITIVE;
        if a <= tiny && e <= tiny {
            return (0.0, 0.0);
        }
        if a <= tiny {
            return (0.0, (f / e).clamp(0.0, 1.0));
        }
        let c = d1.dot(r);
        if e <= tiny {
            return ((-c / a).clamp(0.0, 1.0), 0.0);
        }
        let b = d1.dot(d2);
        let denom = a * e - b * b;
        // Parallel segments: any point of the overlap is closest; start from s = 0.
        let mut s = if denom > tiny {
            ((b * f - c * e) / denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut t = (b * s + f) / e;
        if t < 0.0 {
            t = 0.0;
            s = (-c / a).clamp(0.0, 1.0);
        } else if t > 1.0 {
            t = 1.0;
            s = ((b - c) / a).clamp(0.0, 1.0);
        }
        (s, t)
    }

    /// Distance between two segments.
    #[must_use]
    pub fn distance_to_segment(&self, other: &Segment3) -> f32 {
        let (s, t) = self.closest_parameters(other);
        self.point_at(s).distance(other.point_at(t))
    }
}

/// A similarity transform: uniform scale, then rotation, then translation.
///
/// `p' = translation + rotate(rotation, scale * p)`, the form of `common.transform` used for
/// the model and for the two-hand gesture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Similarity {
    /// Translation, metres.
    pub translation: Vec3,
    /// Unit rotation.
    pub rotation: Quat,
    /// Uniform scale, greater than zero.
    pub scale: f32,
}

impl Similarity {
    /// The transform that changes nothing.
    pub const IDENTITY: Similarity = Similarity {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: 1.0,
    };

    /// Builds a transform; the rotation is renormalised.
    pub fn new(translation: Vec3, rotation: Quat, scale: f32) -> Result<Self, MathError> {
        if !translation.is_finite() {
            return Err(MathError::NonFinite);
        }
        if !scale.is_finite() || scale <= 0.0 {
            return Err(MathError::Scale);
        }
        Ok(Self {
            translation,
            rotation: quat_from_contract(rotation.to_array())?,
            scale,
        })
    }

    /// Builds a transform from the contract DTO.
    pub fn from_contract(t: &common::Transform) -> Result<Self, MathError> {
        Self::new(
            Vec3::from_array(t.translation),
            Quat::from_array(t.rotation),
            t.scale,
        )
    }

    /// The contract DTO of this transform.
    #[must_use]
    pub fn to_contract(&self) -> common::Transform {
        common::Transform {
            translation: self.translation.to_array(),
            rotation: quat_to_contract(self.rotation),
            scale: self.scale,
        }
    }

    /// Applies the transform to a point.
    #[must_use]
    pub fn transform_point(&self, p: Vec3) -> Vec3 {
        self.translation + self.rotation * (p * self.scale)
    }

    /// Applies rotation and scale (no translation) to a displacement.
    #[must_use]
    pub fn transform_vector(&self, v: Vec3) -> Vec3 {
        self.rotation * (v * self.scale)
    }

    /// Applies only the rotation, for unit directions and normals.
    #[must_use]
    pub fn transform_direction(&self, d: Vec3) -> Vec3 {
        self.rotation * d
    }

    /// The inverse transform.
    #[must_use]
    pub fn inverse(&self) -> Similarity {
        let rotation = self.rotation.inverse();
        let scale = 1.0 / self.scale;
        Similarity {
            translation: rotation * (-self.translation * scale),
            rotation,
            scale,
        }
    }

    /// The transform that applies `first` and then `self`.
    #[must_use]
    pub fn after(&self, first: &Similarity) -> Similarity {
        Similarity {
            translation: self.transform_point(first.translation),
            rotation: (self.rotation * first.rotation).normalize(),
            scale: self.scale * first.scale,
        }
    }

    /// The equivalent 4x4 matrix (column vectors, as `glam` uses them).
    #[must_use]
    pub fn to_mat4(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(
            Vec3::splat(self.scale),
            self.rotation,
            self.translation,
        )
    }
}

impl Default for Similarity {
    fn default() -> Self {
        Self::IDENTITY
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{Rng, SeedableRng};
    use rand_chacha::ChaCha8Rng;
    use std::f32::consts::FRAC_PI_2;

    fn close(a: Vec3, b: Vec3, tol: f32) -> bool {
        a.distance(b) <= tol
    }

    fn random_vec(rng: &mut ChaCha8Rng, extent: f32) -> Vec3 {
        Vec3::new(
            rng.gen_range(-extent..extent),
            rng.gen_range(-extent..extent),
            rng.gen_range(-extent..extent),
        )
    }

    fn random_quat(rng: &mut ChaCha8Rng) -> Quat {
        loop {
            let q = Quat::from_xyzw(
                rng.gen_range(-1.0..1.0),
                rng.gen_range(-1.0..1.0),
                rng.gen_range(-1.0..1.0),
                rng.gen_range(-1.0..1.0),
            );
            if q.length() > 0.1 {
                return q.normalize();
            }
        }
    }

    #[test]
    fn contract_quaternions_are_renormalised_or_rejected() {
        let q = quat_from_contract([0.0, 0.0, 0.0, 0.9]).unwrap();
        assert_eq!(q, Quat::IDENTITY);
        let q = quat_from_contract([0.0, 0.6, 0.0, 0.6]).unwrap();
        assert!((q.length() - 1.0).abs() < 1e-6);
        assert!(matches!(
            quat_from_contract([0.0, 0.0, 0.0, 0.49]),
            Err(MathError::QuaternionNorm(_))
        ));
        assert!(matches!(
            quat_from_contract([0.0; 4]),
            Err(MathError::QuaternionNorm(_))
        ));
        assert_eq!(
            quat_from_contract([0.0, f32::NAN, 0.0, 1.0]),
            Err(MathError::NonFinite)
        );
        assert_eq!(quat_to_contract(Quat::IDENTITY), [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn slerp_takes_the_shortest_arc() {
        let a = Quat::IDENTITY;
        let b = Quat::from_rotation_y(FRAC_PI_2);
        let half = slerp_shortest(a, b, 0.5);
        assert!(half.angle_between(Quat::from_rotation_y(FRAC_PI_2 / 2.0)) < 1e-5);
        // The same rotation written with the opposite sign gives the same path.
        let half_neg = slerp_shortest(a, -b, 0.5);
        assert!(half_neg.angle_between(half) < 1e-5);
        // End points.
        assert!(slerp_shortest(a, b, 0.0).angle_between(a) < 1e-6);
        assert!(slerp_shortest(a, b, 1.0).angle_between(b) < 1e-6);
        // Identical inputs do not divide by zero.
        assert!(slerp_shortest(b, b, 0.3).angle_between(b) < 1e-6);
    }

    #[test]
    fn slerp_moves_at_constant_angular_speed() {
        let mut rng = ChaCha8Rng::seed_from_u64(11);
        for _ in 0..200 {
            let a = random_quat(&mut rng);
            let b = random_quat(&mut rng);
            let total = a.angle_between(if a.dot(b) < 0.0 { -b } else { b });
            let w: f32 = rng.gen_range(0.0..1.0);
            let r = slerp_shortest(a, b, w);
            assert!((r.length() - 1.0).abs() < 1e-6);
            let from_a = a.angle_between(if a.dot(r) < 0.0 { -r } else { r });
            assert!(
                (from_a - w * total).abs() < 2e-3,
                "angle {from_a} vs {}",
                w * total
            );
        }
    }

    #[test]
    fn plane_sign_convention() {
        let plane = Plane3::new(Vec3::new(0.0, 0.1, 0.0), Vec3::new(0.0, 2.0, 0.0)).unwrap();
        assert_eq!(plane.normal(), Vec3::Y);
        assert!(plane.hides(Vec3::new(0.3, 0.05, 0.0)));
        assert!(!plane.hides(Vec3::new(0.3, 0.1, 0.0)));
        assert!(!plane.hides(Vec3::new(0.3, 0.2, 0.0)));
        assert!((plane.signed_distance(Vec3::new(1.0, 0.35, -2.0)) - 0.25).abs() < 1e-6);
        assert!(close(
            plane.project(Vec3::new(1.0, 0.35, -2.0)),
            Vec3::new(1.0, 0.1, -2.0),
            1e-6
        ));
        assert_eq!(
            Plane3::new(Vec3::ZERO, Vec3::ZERO),
            Err(MathError::ZeroNormal)
        );
        assert_eq!(
            Plane3::new(Vec3::ZERO, Vec3::new(f32::NAN, 0.0, 1.0)),
            Err(MathError::NonFinite)
        );
        let dto = plane.to_contract();
        assert_eq!(Plane3::from_contract(&dto).unwrap(), plane);
    }

    #[test]
    fn plane_segment_intersection() {
        let plane = Plane3::new(Vec3::ZERO, Vec3::Y).unwrap();
        let crossing = Segment3::new(Vec3::new(0.0, -1.0, 0.0), Vec3::new(0.0, 3.0, 0.0));
        let t = plane.intersect_segment(&crossing).unwrap();
        assert!((t - 0.25).abs() < 1e-6);
        assert!(plane.signed_distance(crossing.point_at(t)).abs() < 1e-6);
        let above = Segment3::new(Vec3::new(0.0, 1.0, 0.0), Vec3::new(1.0, 2.0, 0.0));
        assert_eq!(plane.intersect_segment(&above), None);
        let inside = Segment3::new(Vec3::ZERO, Vec3::X);
        assert_eq!(plane.intersect_segment(&inside), None);
        let touching = Segment3::new(Vec3::ZERO, Vec3::Y);
        assert_eq!(plane.intersect_segment(&touching), Some(0.0));
    }

    #[test]
    fn segment_point_queries() {
        let s = Segment3::new(Vec3::ZERO, Vec3::new(2.0, 0.0, 0.0));
        assert_eq!(s.length(), 2.0);
        assert_eq!(s.closest_parameter(Vec3::new(0.5, 1.0, 0.0)), 0.25);
        assert_eq!(s.closest_point(Vec3::new(-3.0, 1.0, 0.0)), Vec3::ZERO);
        assert_eq!(
            s.closest_point(Vec3::new(9.0, 1.0, 0.0)),
            Vec3::new(2.0, 0.0, 0.0)
        );
        assert!((s.distance_to_point(Vec3::new(1.0, 0.0, 3.0)) - 3.0).abs() < 1e-6);
        let degenerate = Segment3::new(Vec3::ONE, Vec3::ONE);
        assert_eq!(degenerate.closest_parameter(Vec3::ZERO), 0.0);
        assert!((degenerate.distance_to_point(Vec3::ZERO) - 3.0f32.sqrt()).abs() < 1e-6);
    }

    #[test]
    fn segment_segment_distance_known_cases() {
        let a = Segment3::new(Vec3::new(-1.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0));
        // Crossing above the middle.
        let b = Segment3::new(Vec3::new(0.0, 0.5, -1.0), Vec3::new(0.0, 0.5, 1.0));
        assert!((a.distance_to_segment(&b) - 0.5).abs() < 1e-6);
        assert_eq!(a.closest_parameters(&b), (0.5, 0.5));
        // Parallel, offset.
        let c = Segment3::new(Vec3::new(-1.0, 2.0, 0.0), Vec3::new(1.0, 2.0, 0.0));
        assert!((a.distance_to_segment(&c) - 2.0).abs() < 1e-6);
        // Collinear, separated by a gap of 1.
        let d = Segment3::new(Vec3::new(2.0, 0.0, 0.0), Vec3::new(5.0, 0.0, 0.0));
        assert!((a.distance_to_segment(&d) - 1.0).abs() < 1e-6);
        // End to end, skewed.
        let e = Segment3::new(Vec3::new(3.0, 4.0, 0.0), Vec3::new(3.0, 9.0, 0.0));
        assert!((a.distance_to_segment(&e) - (4.0f32 * 4.0 + 2.0 * 2.0).sqrt()).abs() < 1e-5);
        // Degenerate against segment and against degenerate.
        let p = Segment3::new(Vec3::new(0.0, 0.0, 7.0), Vec3::new(0.0, 0.0, 7.0));
        assert!((a.distance_to_segment(&p) - 7.0).abs() < 1e-6);
        assert!((p.distance_to_segment(&a) - 7.0).abs() < 1e-6);
        assert_eq!(p.distance_to_segment(&p), 0.0);
    }

    /// The closed-form answer must not be beaten by a dense sampling of both segments.
    #[test]
    fn segment_segment_distance_is_minimal_on_random_input() {
        let mut rng = ChaCha8Rng::seed_from_u64(7);
        for _ in 0..300 {
            let a = Segment3::new(random_vec(&mut rng, 1.0), random_vec(&mut rng, 1.0));
            let b = Segment3::new(random_vec(&mut rng, 1.0), random_vec(&mut rng, 1.0));
            let d = a.distance_to_segment(&b);
            let mut best = f32::INFINITY;
            for i in 0..=40 {
                for j in 0..=40 {
                    let pa = a.point_at(i as f32 / 40.0);
                    let pb = b.point_at(j as f32 / 40.0);
                    best = best.min(pa.distance(pb));
                }
            }
            assert!(
                d <= best + 1e-5,
                "closed form {d} worse than sampled {best}"
            );
            // The sampling step bounds how much better the exact answer can be.
            assert!(best - d <= (a.length() + b.length()) / 40.0 + 1e-5);
            assert!((b.distance_to_segment(&a) - d).abs() < 1e-5);
        }
    }

    #[test]
    fn similarity_follows_the_contract_formula() {
        let t = Similarity::new(
            Vec3::new(0.0, 0.15, 0.0),
            Quat::from_rotation_y(FRAC_PI_2),
            2.0,
        )
        .unwrap();
        // scale, then rotate (+90 degrees about Y sends +X to -Z), then translate.
        let p = t.transform_point(Vec3::new(0.1, 0.0, 0.0));
        assert!(close(p, Vec3::new(0.0, 0.15, -0.2), 1e-6), "{p}");
        assert!(close(
            t.transform_vector(Vec3::X),
            Vec3::new(0.0, 0.0, -2.0),
            1e-6
        ));
        assert!(close(
            t.transform_direction(Vec3::X),
            Vec3::new(0.0, 0.0, -1.0),
            1e-6
        ));
        assert_eq!(Similarity::default(), Similarity::IDENTITY);
        assert_eq!(Similarity::IDENTITY.transform_point(Vec3::ONE), Vec3::ONE);
        assert_eq!(
            Similarity::new(Vec3::ZERO, Quat::IDENTITY, 0.0),
            Err(MathError::Scale)
        );
        assert_eq!(
            Similarity::new(Vec3::ZERO, Quat::IDENTITY, f32::NAN),
            Err(MathError::Scale)
        );
        assert!(matches!(
            Similarity::new(Vec3::ZERO, Quat::from_xyzw(0.0, 0.0, 0.0, 0.1), 1.0),
            Err(MathError::QuaternionNorm(_))
        ));
        let model = Similarity::from_contract(&common::Transform::DEFAULT_MODEL).unwrap();
        assert_eq!(model.to_contract(), common::Transform::DEFAULT_MODEL);
        assert_eq!(model.transform_point(Vec3::ZERO), Vec3::new(0.0, 0.15, 0.0));
    }

    #[test]
    fn similarity_inverse_composition_and_matrix_agree() {
        let mut rng = ChaCha8Rng::seed_from_u64(3);
        for _ in 0..200 {
            let a = Similarity::new(
                random_vec(&mut rng, 0.5),
                random_quat(&mut rng),
                rng.gen_range(0.25..4.0),
            )
            .unwrap();
            let b = Similarity::new(
                random_vec(&mut rng, 0.5),
                random_quat(&mut rng),
                rng.gen_range(0.25..4.0),
            )
            .unwrap();
            let p = random_vec(&mut rng, 0.5);
            assert!(close(
                a.inverse().transform_point(a.transform_point(p)),
                p,
                2e-5
            ));
            assert!(close(
                a.after(&b).transform_point(p),
                a.transform_point(b.transform_point(p)),
                2e-5
            ));
            assert!(close(
                a.to_mat4().transform_point3(p),
                a.transform_point(p),
                2e-5
            ));
        }
    }
}
