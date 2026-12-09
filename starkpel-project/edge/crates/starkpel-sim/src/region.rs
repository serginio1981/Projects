//! Volumes and blade sweeps used to select the tetrahedra to remove.

use glam::Vec3;
use serde::{Deserialize, Serialize};

/// A solid region used by `resect`: a tetrahedron is removed when its centroid, in the
/// current (deformed) configuration, lies inside the region. Boundaries are inclusive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Region {
    /// Ball of radius `radius` (m) around `center`.
    Sphere {
        /// Centre of the ball.
        center: Vec3,
        /// Radius in metres.
        radius: f32,
    },
    /// All points within `radius` (m) of the segment `a..b`.
    Capsule {
        /// First end of the axis segment.
        a: Vec3,
        /// Second end of the axis segment.
        b: Vec3,
        /// Radius in metres.
        radius: f32,
    },
    /// Union of other regions. An empty union contains nothing.
    Union {
        /// The regions whose union is taken.
        regions: Vec<Region>,
    },
}

impl Region {
    /// Convenience constructor for [`Region::Sphere`].
    pub fn sphere(center: Vec3, radius: f32) -> Self {
        Region::Sphere { center, radius }
    }

    /// Convenience constructor for [`Region::Capsule`].
    pub fn capsule(a: Vec3, b: Vec3, radius: f32) -> Self {
        Region::Capsule { a, b, radius }
    }

    /// Convenience constructor for [`Region::Union`].
    pub fn union(regions: Vec<Region>) -> Self {
        Region::Union { regions }
    }

    /// `true` when every coordinate and radius is finite and no radius is negative.
    /// Invalid regions contain no point.
    pub fn is_valid(&self) -> bool {
        match self {
            Region::Sphere { center, radius } => {
                center.is_finite() && radius.is_finite() && *radius >= 0.0
            }
            Region::Capsule { a, b, radius } => {
                a.is_finite() && b.is_finite() && radius.is_finite() && *radius >= 0.0
            }
            Region::Union { regions } => regions.iter().all(Region::is_valid),
        }
    }

    /// Whether `p` lies inside the region (boundary included).
    pub fn contains(&self, p: Vec3) -> bool {
        match self {
            Region::Sphere { center, radius } => {
                center.is_finite()
                    && radius.is_finite()
                    && *radius >= 0.0
                    && (p - *center).length_squared() <= radius * radius
            }
            Region::Capsule { a, b, radius } => {
                if !(a.is_finite() && b.is_finite() && radius.is_finite() && *radius >= 0.0) {
                    return false;
                }
                let ab = *b - *a;
                let len_sq = ab.length_squared();
                let t = if len_sq > 0.0 {
                    ((p - *a).dot(ab) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let closest = *a + ab * t;
                (p - closest).length_squared() <= radius * radius
            }
            Region::Union { regions } => regions.iter().any(|r| r.contains(p)),
        }
    }
}

/// The surface swept by a straight blade edge between two instants.
///
/// The blade edge is the segment `a0..b0` at the first instant and `a1..b1` at the second.
/// The swept quadrilateral `(a0, b0, b1, a1)` is treated as the two triangles
/// `(a0, b0, b1)` and `(a0, b1, a1)`; `incise` removes every live tetrahedron that has an edge
/// crossing either triangle. A blade that did not move sweeps no area and removes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BladeSweep {
    /// First end of the blade edge at the first instant.
    pub a0: Vec3,
    /// Second end of the blade edge at the first instant.
    pub b0: Vec3,
    /// First end of the blade edge at the second instant.
    pub a1: Vec3,
    /// Second end of the blade edge at the second instant.
    pub b1: Vec3,
}

impl BladeSweep {
    /// Builds a sweep from the blade segment at two instants.
    pub fn new(a0: Vec3, b0: Vec3, a1: Vec3, b1: Vec3) -> Self {
        Self { a0, b0, a1, b1 }
    }

    /// `true` when every coordinate is finite. Non-finite sweeps remove nothing.
    pub fn is_valid(&self) -> bool {
        self.a0.is_finite() && self.b0.is_finite() && self.a1.is_finite() && self.b1.is_finite()
    }

    /// The two triangles that approximate the swept quadrilateral.
    pub fn triangles(&self) -> [[Vec3; 3]; 2] {
        [[self.a0, self.b0, self.b1], [self.a0, self.b1, self.a1]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sphere_containment_is_inclusive() {
        let s = Region::sphere(Vec3::new(1.0, 0.0, 0.0), 0.5);
        assert!(s.contains(Vec3::new(1.0, 0.0, 0.0)));
        assert!(s.contains(Vec3::new(1.5, 0.0, 0.0)));
        assert!(!s.contains(Vec3::new(1.51, 0.0, 0.0)));
        assert!(!s.contains(Vec3::new(1.0, 0.4, 0.4)));
    }

    #[test]
    fn capsule_containment_covers_axis_and_caps() {
        let c = Region::capsule(Vec3::ZERO, Vec3::new(2.0, 0.0, 0.0), 0.5);
        assert!(c.contains(Vec3::new(1.0, 0.49, 0.0)));
        assert!(!c.contains(Vec3::new(1.0, 0.51, 0.0)));
        assert!(
            c.contains(Vec3::new(-0.49, 0.0, 0.0)),
            "cap at the first end"
        );
        assert!(
            c.contains(Vec3::new(2.49, 0.0, 0.0)),
            "cap at the second end"
        );
        assert!(
            !c.contains(Vec3::new(2.4, 0.4, 0.0)),
            "outside the rounded cap"
        );
        // A capsule of zero length is a sphere.
        let d = Region::capsule(Vec3::ONE, Vec3::ONE, 0.25);
        assert!(d.contains(Vec3::new(1.2, 1.0, 1.0)));
        assert!(!d.contains(Vec3::new(1.3, 1.0, 1.0)));
    }

    #[test]
    fn union_is_the_logical_or_of_its_parts() {
        let u = Region::union(vec![
            Region::sphere(Vec3::ZERO, 0.1),
            Region::union(vec![Region::sphere(Vec3::new(1.0, 0.0, 0.0), 0.1)]),
        ]);
        assert!(u.contains(Vec3::new(0.05, 0.0, 0.0)));
        assert!(u.contains(Vec3::new(1.05, 0.0, 0.0)));
        assert!(!u.contains(Vec3::new(0.5, 0.0, 0.0)));
        assert!(!Region::union(vec![]).contains(Vec3::ZERO));
    }

    #[test]
    fn invalid_regions_contain_nothing() {
        let nan = Region::sphere(Vec3::new(f32::NAN, 0.0, 0.0), 1.0);
        assert!(!nan.is_valid());
        assert!(!nan.contains(Vec3::ZERO));
        let negative = Region::sphere(Vec3::ZERO, -1.0);
        assert!(!negative.is_valid());
        assert!(!negative.contains(Vec3::ZERO));
        let inf = Region::capsule(Vec3::ZERO, Vec3::ONE, f32::INFINITY);
        assert!(!inf.is_valid());
        assert!(!inf.contains(Vec3::ZERO));
        assert!(Region::union(vec![Region::sphere(Vec3::ZERO, 1.0)]).is_valid());
        assert!(!Region::union(vec![nan]).is_valid());
    }

    #[test]
    fn region_round_trips_through_json_with_a_kind_tag() {
        let region = Region::union(vec![
            Region::sphere(Vec3::new(0.0, 0.5, 0.25), 0.125),
            Region::capsule(Vec3::ZERO, Vec3::ONE, 0.5),
        ]);
        let json = serde_json::to_string(&region).unwrap();
        assert!(json.contains("\"kind\":\"union\""), "{json}");
        assert!(json.contains("\"kind\":\"sphere\""), "{json}");
        assert!(json.contains("\"kind\":\"capsule\""), "{json}");
        assert_eq!(serde_json::from_str::<Region>(&json).unwrap(), region);
    }

    #[test]
    fn blade_sweep_triangles_cover_the_quad() {
        let sweep = BladeSweep::new(
            Vec3::ZERO,
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(1.0, 1.0, 0.0),
        );
        assert!(sweep.is_valid());
        let area: f32 = sweep
            .triangles()
            .iter()
            .map(|t| 0.5 * (t[1] - t[0]).cross(t[2] - t[0]).length())
            .sum();
        assert!((area - 1.0).abs() < 1e-6);
        let bad = BladeSweep {
            b1: Vec3::new(f32::NAN, 0.0, 0.0),
            ..sweep
        };
        assert!(!bad.is_valid());
    }
}
