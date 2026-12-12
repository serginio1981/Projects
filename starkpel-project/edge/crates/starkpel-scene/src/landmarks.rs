//! Distance queries against the landmarks of a case (`specs/case-bundle.md`, section 4).
//!
//! Landmarks are in the case frame and at the rest phase. A query **probe** is a point, a
//! solid sphere or a solid capsule (a segment with a radius), also in the case frame. The
//! distance between a probe and a landmark is the distance between the two solids: 0 when
//! they touch or overlap. For a point probe it is the `d(p)` of the contract.
//!
//! Margins are parameters of the caller. This module states no clinical threshold.

use glam::{DVec3, Vec3};
use starkpel_core::ids::Slug;
use starkpel_core::manifest::{Landmark, LandmarkGeometry, LandmarkKind};
use starkpel_core::math::Segment3;
use starkpel_core::{ContractError, Validate};
use thiserror::Error;

/// Errors of the landmark queries.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum LandmarkError {
    /// A coordinate or radius of the probe is NaN or infinite.
    #[error("the probe has a non-finite coordinate or radius")]
    NonFiniteProbe,
    /// The probe radius or the margin is negative.
    #[error("radius and margin must not be negative")]
    Negative,
    /// No landmark has this identifier.
    #[error("no landmark `{0}`")]
    UnknownLandmark(String),
    /// Two landmarks share an identifier.
    #[error("landmark identifier `{0}` is repeated")]
    DuplicateId(String),
    /// A landmark breaks its contract.
    #[error(transparent)]
    Invalid(#[from] ContractError),
}

/// The query solid, in the case frame, metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Probe {
    /// A point.
    Point(Vec3),
    /// A solid sphere.
    Sphere {
        /// Centre.
        center: Vec3,
        /// Radius, not negative.
        radius: f32,
    },
    /// A solid capsule: the points within `radius` of the segment `a`–`b`.
    Capsule {
        /// One end of the axis.
        a: Vec3,
        /// The other end.
        b: Vec3,
        /// Radius, not negative.
        radius: f32,
    },
}

impl Probe {
    fn check(&self) -> Result<(), LandmarkError> {
        let (finite, radius) = match *self {
            Probe::Point(p) => (p.is_finite(), 0.0),
            Probe::Sphere { center, radius } => (center.is_finite() && radius.is_finite(), radius),
            Probe::Capsule { a, b, radius } => {
                (a.is_finite() && b.is_finite() && radius.is_finite(), radius)
            }
        };
        if !finite {
            return Err(LandmarkError::NonFiniteProbe);
        }
        if radius < 0.0 {
            return Err(LandmarkError::Negative);
        }
        Ok(())
    }

    /// The axis of the probe (a point is a segment of length 0) and its radius.
    fn core(&self) -> (Segment3, f64) {
        match *self {
            Probe::Point(p) => (Segment3::new(p, p), 0.0),
            Probe::Sphere { center, radius } => (Segment3::new(center, center), f64::from(radius)),
            Probe::Capsule { a, b, radius } => (Segment3::new(a, b), f64::from(radius)),
        }
    }
}

/// How large the margin of a proximity query is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Margin {
    /// The same margin for every landmark, metres.
    Fixed(f64),
    /// Each landmark's own `uncertainty_margin_m` (the rule of the warning
    /// `landmark_margin_violated`).
    Uncertainty,
    /// Each landmark's `uncertainty_margin_m` plus this many metres.
    UncertaintyPlus(f64),
}

/// The distance between a probe and one landmark.
#[derive(Debug, Clone, PartialEq)]
pub struct LandmarkDistance {
    /// Position of the landmark in the set (manifest order).
    pub index: usize,
    /// Identifier of the landmark.
    pub id: Slug,
    /// Distance between the two solids, metres; 0 when they touch or overlap.
    pub distance_m: f64,
    /// Point of the landmark geometry closest to the probe axis (for a point probe, the
    /// "closest point" of the contract table).
    pub closest_on_landmark: Vec3,
    /// Point of the probe solid closest to the landmark.
    pub closest_on_probe: Vec3,
}

/// Closest pair between a landmark geometry and a segment: (point on the geometry, point on the
/// segment, distance between those two points), all in binary64.
fn closest_to_segment(geometry: &LandmarkGeometry, axis: &Segment3) -> (DVec3, DVec3, f64) {
    match geometry {
        LandmarkGeometry::Point { position } => {
            let p = Vec3::from_array(*position);
            let q = axis.closest_point(p).as_dvec3();
            let p = p.as_dvec3();
            (p, q, p.distance(q))
        }
        LandmarkGeometry::Polyline { points, closed } => {
            let n = points.len();
            let segments = if *closed { n } else { n.saturating_sub(1) };
            let mut best: Option<(DVec3, DVec3, f64)> = None;
            for i in 0..segments {
                let a = Vec3::from_array(points[i]);
                let b = Vec3::from_array(points[(i + 1) % n]);
                let segment = Segment3::new(a, b);
                let (s, t) = segment.closest_parameters(axis);
                let on_line = segment.point_at(s).as_dvec3();
                let on_axis = axis.point_at(t).as_dvec3();
                let d = on_line.distance(on_axis);
                if best.is_none_or(|(_, _, b)| d < b) {
                    best = Some((on_line, on_axis, d));
                }
            }
            // The schema guarantees at least two points; a single point is treated as one.
            best.unwrap_or_else(|| {
                let p = points.first().map_or(Vec3::ZERO, |p| Vec3::from_array(*p));
                let q = axis.closest_point(p).as_dvec3();
                (p.as_dvec3(), q, p.as_dvec3().distance(q))
            })
        }
        LandmarkGeometry::Sphere { center, radius_m } => {
            let c = Vec3::from_array(*center);
            let q = axis.closest_point(c).as_dvec3();
            let c = c.as_dvec3();
            let from_center = q.distance(c);
            if from_center <= *radius_m {
                // The axis point is inside the solid sphere.
                (q, q, 0.0)
            } else {
                let on_surface = c + (q - c) * (*radius_m / from_center);
                (on_surface, q, from_center - radius_m)
            }
        }
    }
}

/// The landmarks of a case with their queries.
#[derive(Debug, Clone, PartialEq)]
pub struct LandmarkSet {
    landmarks: Vec<Landmark>,
}

impl LandmarkSet {
    /// The landmarks of a manifest that already passed its checks (only the loader builds a
    /// set without checking it; any other caller goes through [`Self::new`]).
    #[must_use]
    pub(crate) fn from_manifest(landmarks: &[Landmark]) -> Self {
        Self {
            landmarks: landmarks.to_vec(),
        }
    }

    /// Builds a set from landmarks that are checked here (contract rules, unique ids).
    pub fn new(landmarks: Vec<Landmark>) -> Result<Self, LandmarkError> {
        for (i, landmark) in landmarks.iter().enumerate() {
            landmark
                .validate()
                .map_err(|e| e.at(&format!("landmarks[{i}]")))?;
            if landmarks[..i].iter().any(|other| other.id == landmark.id) {
                return Err(LandmarkError::DuplicateId(landmark.id.to_string()));
            }
        }
        Ok(Self { landmarks })
    }

    /// Number of landmarks.
    #[must_use]
    pub fn len(&self) -> usize {
        self.landmarks.len()
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.landmarks.is_empty()
    }

    /// The landmarks in manifest order.
    #[must_use]
    pub fn as_slice(&self) -> &[Landmark] {
        &self.landmarks
    }

    /// A landmark by identifier, with its index.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<(usize, &Landmark)> {
        self.landmarks
            .iter()
            .enumerate()
            .find(|(_, l)| l.id.as_str() == id)
    }

    fn distance_at(&self, index: usize, probe: &Probe) -> LandmarkDistance {
        let landmark = &self.landmarks[index];
        let (axis, radius) = probe.core();
        let (on_landmark, on_axis, d_axis) = closest_to_segment(&landmark.geometry, &axis);
        // The probe surface point towards the landmark (the axis point itself when the landmark
        // is within the radius).
        let toward = (on_landmark - on_axis).normalize_or_zero();
        let on_probe = on_axis + toward * radius.min(d_axis);
        LandmarkDistance {
            index,
            id: landmark.id.clone(),
            distance_m: (d_axis - radius).max(0.0),
            closest_on_landmark: on_landmark.as_vec3(),
            closest_on_probe: on_probe.as_vec3(),
        }
    }

    /// Distance from the probe to the landmark `id`.
    pub fn distance_to(&self, id: &str, probe: &Probe) -> Result<LandmarkDistance, LandmarkError> {
        probe.check()?;
        let (index, _) = self
            .get(id)
            .ok_or_else(|| LandmarkError::UnknownLandmark(id.to_owned()))?;
        Ok(self.distance_at(index, probe))
    }

    /// Distance from the probe to every landmark, in manifest order, into `out` (cleared
    /// first). Reusing `out` avoids allocating once it has grown.
    pub fn distances_into(
        &self,
        probe: &Probe,
        out: &mut Vec<LandmarkDistance>,
    ) -> Result<(), LandmarkError> {
        probe.check()?;
        out.clear();
        out.extend((0..self.landmarks.len()).map(|i| self.distance_at(i, probe)));
        Ok(())
    }

    /// Distance from the probe to every landmark, in manifest order.
    pub fn distances(&self, probe: &Probe) -> Result<Vec<LandmarkDistance>, LandmarkError> {
        let mut out = Vec::with_capacity(self.landmarks.len());
        self.distances_into(probe, &mut out)?;
        Ok(out)
    }

    /// The nearest landmark (the first in manifest order on a tie), or `None` without
    /// landmarks.
    pub fn nearest(&self, probe: &Probe) -> Result<Option<LandmarkDistance>, LandmarkError> {
        probe.check()?;
        let mut best: Option<LandmarkDistance> = None;
        for i in 0..self.landmarks.len() {
            let d = self.distance_at(i, probe);
            if best.as_ref().is_none_or(|b| d.distance_m < b.distance_m) {
                best = Some(d);
            }
        }
        Ok(best)
    }

    /// The landmarks whose distance to the probe is at most the margin (inclusive, as in the
    /// contract rule `d(a) <= uncertainty_margin_m`), in manifest order. For proximity
    /// warnings; the margin is the caller's choice.
    pub fn within(
        &self,
        probe: &Probe,
        margin: Margin,
    ) -> Result<Vec<LandmarkDistance>, LandmarkError> {
        probe.check()?;
        let extra = match margin {
            Margin::Fixed(m) | Margin::UncertaintyPlus(m) => m,
            Margin::Uncertainty => 0.0,
        };
        if !extra.is_finite() {
            return Err(LandmarkError::NonFiniteProbe);
        }
        if extra < 0.0 {
            return Err(LandmarkError::Negative);
        }
        Ok((0..self.landmarks.len())
            .map(|i| self.distance_at(i, probe))
            .filter(|d| {
                let own = self.landmarks[d.index].uncertainty_margin_m;
                let limit = match margin {
                    Margin::Fixed(m) => m,
                    Margin::Uncertainty => own,
                    Margin::UncertaintyPlus(m) => own + m,
                };
                d.distance_m <= limit
            })
            .collect())
    }

    /// The `hard_limit` landmarks (always spheres) that contain `point`:
    /// `|point - center| <= radius_m`. The margin does not enlarge a hard limit
    /// (`specs/case-bundle.md`, section 4). A non-finite point is contained in none.
    pub fn hard_limits_containing(&self, point: Vec3) -> impl Iterator<Item = &Landmark> + '_ {
        self.landmarks
            .iter()
            .filter(move |l| hard_limit_contains(l, point))
    }

    /// The `hard_limit` landmarks that contain at least one of the points (for instance the
    /// rest centroids of the tetrahedra removed in one step), in manifest order: one
    /// `hard_limit_violated` event per landmark and step.
    #[must_use]
    pub fn hard_limits_hit(&self, points: &[Vec3]) -> Vec<Slug> {
        self.landmarks
            .iter()
            .filter(|l| points.iter().any(|&p| hard_limit_contains(l, p)))
            .map(|l| l.id.clone())
            .collect()
    }
}

/// Whether `l` is a `hard_limit` sphere that contains the finite point `p`.
fn hard_limit_contains(l: &Landmark, p: Vec3) -> bool {
    p.is_finite()
        && l.kind == LandmarkKind::HardLimit
        && matches!(&l.geometry, LandmarkGeometry::Sphere { center, radius_m }
            if p.as_dvec3().distance(Vec3::from_array(*center).as_dvec3()) <= *radius_m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use starkpel_core::manifest::{LandmarkOrigin, LandmarkRole};

    fn landmark(id: &str, kind: LandmarkKind, geometry: LandmarkGeometry, margin: f64) -> Landmark {
        Landmark {
            id: Slug::new(id).unwrap(),
            label: id.to_owned(),
            role: LandmarkRole::RiskStructure,
            kind,
            geometry,
            uncertainty_margin_m: margin,
            origin: LandmarkOrigin::Synthetic,
            demo_value: true,
        }
    }

    #[test]
    fn set_rules() {
        let a = landmark(
            "a",
            LandmarkKind::Advisory,
            LandmarkGeometry::Point { position: [0.0; 3] },
            0.0,
        );
        assert!(LandmarkSet::new(vec![a.clone(), a.clone()]).is_err());
        let bad = landmark(
            "b",
            LandmarkKind::HardLimit,
            LandmarkGeometry::Point { position: [0.0; 3] },
            0.0,
        );
        assert!(matches!(
            LandmarkSet::new(vec![bad]),
            Err(LandmarkError::Invalid(_))
        ));
        let set = LandmarkSet::new(vec![a]).unwrap();
        assert_eq!(set.len(), 1);
        assert!(set.get("a").is_some());
        assert!(matches!(
            set.distance_to("zz", &Probe::Point(Vec3::ZERO)),
            Err(LandmarkError::UnknownLandmark(_))
        ));
    }

    #[test]
    fn boundaries_are_inclusive() {
        // Values exact in binary32 and binary64: |(0.75,0,0) - (0.5,0,0)| = 0.25 exactly.
        let wall = landmark(
            "wall",
            LandmarkKind::HardLimit,
            LandmarkGeometry::Sphere {
                center: [0.5, 0.0, 0.0],
                radius_m: 0.25,
            },
            0.125,
        );
        let spot = landmark(
            "spot",
            LandmarkKind::Advisory,
            LandmarkGeometry::Point { position: [0.0; 3] },
            0.25,
        );
        let set = LandmarkSet::new(vec![wall, spot]).unwrap();

        // Hard limit `|p - c| <= r`: a point on the surface is contained, one binary32 step
        // further out is not, and the margin does not enlarge it.
        assert_eq!(set.hard_limits_hit(&[Vec3::new(0.75, 0.0, 0.0)]).len(), 1);
        assert_eq!(
            set.hard_limits_containing(Vec3::new(0.25, 0.0, 0.0))
                .count(),
            1
        );
        let beyond = f32::from_bits(0.75f32.to_bits() + 1);
        assert!(set
            .hard_limits_hit(&[Vec3::new(beyond, 0.0, 0.0)])
            .is_empty());
        assert!(set.hard_limits_hit(&[Vec3::new(0.8, 0.0, 0.0)]).is_empty());

        // `within` is `d <= margin`. From (0.25, 0, 0): the wall surface is at 0 and the spot at
        // exactly 0.25, which is its own margin.
        let ids = |v: Vec<LandmarkDistance>| -> Vec<String> {
            v.into_iter().map(|d| d.id.to_string()).collect()
        };
        let at = Probe::Point(Vec3::new(0.25, 0.0, 0.0));
        assert_eq!(set.distance_to("spot", &at).unwrap().distance_m, 0.25);
        assert_eq!(
            ids(set.within(&at, Margin::Uncertainty).unwrap()),
            ["wall", "spot"]
        );
        assert_eq!(ids(set.within(&at, Margin::Fixed(0.0)).unwrap()), ["wall"]);
        assert_eq!(
            ids(set.within(&at, Margin::Fixed(0.25)).unwrap()),
            ["wall", "spot"]
        );
        let below = f64::from_bits(0.25f64.to_bits() - 1);
        assert_eq!(
            ids(set.within(&at, Margin::Fixed(below)).unwrap()),
            ["wall"]
        );
    }
}
