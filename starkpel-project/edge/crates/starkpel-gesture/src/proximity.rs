//! Proximity queries against the scene surface, used for snapping and targeting metrics.
//!
//! The crate does not know the scene: the runtime implements [`ProximityQuery`] (for
//! example over the mesh of the case) and passes it to each step. Two simple implementations
//! are provided for tests and calibration (a plane and a sphere).

use glam::Vec3;
use starkpel_core::math::Plane3;

/// The closest surface point to a query point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceHit {
    /// Closest point of the surface, scene coordinates, metres.
    pub point: Vec3,
    /// Distance from the query point to `point`, metres. It may be signed (negative inside the
    /// surface); the engine uses its absolute value.
    pub distance_m: f32,
}

/// Closest-point query implemented by the runtime.
///
/// Implementations must be deterministic for the replay to reproduce a session. Returning
/// `None` means "no surface known"; a hit with non-finite values is ignored.
pub trait ProximityQuery {
    /// The closest surface point to `p`, if any.
    fn closest_point(&self, p: Vec3) -> Option<SurfaceHit>;
}

/// The plane as a surface (closest point = orthogonal projection, signed distance).
impl ProximityQuery for Plane3 {
    fn closest_point(&self, p: Vec3) -> Option<SurfaceHit> {
        Some(SurfaceHit {
            point: self.project(p),
            distance_m: self.signed_distance(p),
        })
    }
}

/// A sphere surface (negative distance inside).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SphereSurface {
    /// Centre, metres.
    pub center: Vec3,
    /// Radius, metres.
    pub radius_m: f32,
}

impl ProximityQuery for SphereSurface {
    fn closest_point(&self, p: Vec3) -> Option<SurfaceHit> {
        let offset = p - self.center;
        let direction = offset.try_normalize()?;
        Some(SurfaceHit {
            point: self.center + direction * self.radius_m,
            distance_m: offset.length() - self.radius_m,
        })
    }
}

/// Result of snapping a point to the surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Snapped {
    /// The point used (snapped or not).
    pub point: Vec3,
    /// The point was moved onto the surface.
    pub snapped: bool,
    /// Absolute distance from the unsnapped point to the surface, if a surface is known.
    pub surface_distance_m: Option<f32>,
}

/// Queries the surface and snaps `p` onto it when it is within `radius_m` (and `enabled`).
pub(crate) fn snap(
    query: Option<&dyn ProximityQuery>,
    p: Vec3,
    radius_m: f32,
    enabled: bool,
) -> Snapped {
    let hit = query
        .and_then(|q| q.closest_point(p))
        .filter(|h| h.point.is_finite() && h.distance_m.is_finite());
    let distance = hit.map(|h| h.distance_m.abs());
    match hit {
        Some(h) if enabled && h.distance_m.abs() <= radius_m => Snapped {
            point: h.point,
            snapped: true,
            surface_distance_m: distance,
        },
        _ => Snapped {
            point: p,
            snapped: false,
            surface_distance_m: distance,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Broken;
    impl ProximityQuery for Broken {
        fn closest_point(&self, _p: Vec3) -> Option<SurfaceHit> {
            Some(SurfaceHit {
                point: Vec3::NAN,
                distance_m: 0.0,
            })
        }
    }

    #[test]
    fn snapping_respects_radius_and_ignores_broken_hits() {
        let floor = Plane3::new(Vec3::ZERO, Vec3::Y).unwrap();
        let near = snap(Some(&floor), Vec3::new(0.1, 0.004, 0.0), 0.005, true);
        assert!(near.snapped);
        assert_eq!(near.point, Vec3::new(0.1, 0.0, 0.0));
        let far = snap(Some(&floor), Vec3::new(0.1, 0.006, 0.0), 0.005, true);
        assert!(!far.snapped);
        assert!((far.surface_distance_m.unwrap() - 0.006).abs() < 1e-7);
        let disabled = snap(Some(&floor), Vec3::new(0.1, 0.001, 0.0), 0.005, false);
        assert!(!disabled.snapped);
        let broken = snap(Some(&Broken), Vec3::ONE, 1.0, true);
        assert_eq!((broken.point, broken.snapped), (Vec3::ONE, false));
        assert_eq!(broken.surface_distance_m, None);
        let sphere = SphereSurface {
            center: Vec3::ZERO,
            radius_m: 0.1,
        };
        let hit = sphere.closest_point(Vec3::new(0.0, 0.0, 0.05)).unwrap();
        assert!((hit.distance_m + 0.05).abs() < 1e-7);
        assert_eq!(sphere.closest_point(Vec3::ZERO), None);
    }
}
