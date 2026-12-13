//! Residual wall thickness on the **rest configuration** of the simulated region
//! (`docs/07-borde-tiempo-real.md`, section 8.4).
//!
//! The deformed configuration changes while the tissue is grabbed; the wall the operator cut
//! through does not. So thickness is measured on the rest positions, over the tetrahedra that
//! are still live: a line is clipped against every tetrahedron (a convex cell), the intervals
//! are merged, and the live length inside the original tissue interval is the thickness.
//!
//! For a removed tetrahedron the line goes through its rest centroid along the outward normal
//! of the nearest boundary face of the **original** mesh: that is the local "through the wall"
//! direction. Zero live length along it means the removal went through the wall
//! (perforation).

use std::collections::BTreeSet;

use glam::Vec3;

/// A face of the original boundary (a tetrahedron face that no other tetrahedron shares).
#[derive(Debug, Clone, Copy, PartialEq)]
struct BoundaryFace {
    centroid: Vec3,
    normal: Vec3,
}

/// Rest geometry of a tetrahedral region, with what the thickness queries need.
#[derive(Debug, Clone, PartialEq)]
pub struct RestGeometry {
    rest: Vec<Vec3>,
    tets: Vec<[u32; 4]>,
    centroids: Vec<Vec3>,
    boundary: Vec<BoundaryFace>,
    /// Inward-facing half-spaces of each tetrahedron: `dot(n, p) <= d` for the 4 faces.
    planes: Vec<[(Vec3, f32); 4]>,
}

/// One line query: where it goes, what tissue it crosses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WallProbe {
    /// Index of the removed tetrahedron the line goes through.
    pub tet: usize,
    /// Rest centroid of that tetrahedron (case frame, metres).
    pub centroid: Vec3,
    /// Direction of the line (unit).
    pub direction: Vec3,
    /// Length of the original tissue interval that contains the centroid, metres.
    pub original_m: f32,
    /// Live tissue length inside that interval, metres.
    pub live_m: f32,
}

/// Maximum number of lines evaluated per query; above it the removed tetrahedra are sampled
/// evenly (declared limit: a very large removal is checked on a sample).
pub const MAX_PROBES: usize = 256;

impl RestGeometry {
    /// Builds the geometry; tetrahedra that reference a missing node are ignored.
    #[must_use]
    pub fn new(rest: &[Vec3], tets: &[[u32; 4]]) -> Self {
        let n = rest.len();
        let valid = |t: &[u32; 4]| t.iter().all(|&i| (i as usize) < n);
        let tets: Vec<[u32; 4]> = tets.to_vec();
        let mut centroids = Vec::with_capacity(tets.len());
        let mut planes = Vec::with_capacity(tets.len());
        for t in &tets {
            if !valid(t) {
                centroids.push(Vec3::ZERO);
                planes.push([(Vec3::ZERO, -1.0); 4]);
                continue;
            }
            let p = t.map(|i| rest[i as usize]);
            let c = (p[0] + p[1] + p[2] + p[3]) * 0.25;
            centroids.push(c);
            let mut tp = [(Vec3::ZERO, 0.0f32); 4];
            for (k, slot) in tp.iter_mut().enumerate() {
                let (a, b, cc) = face_points(&p, k);
                let mut normal = (b - a).cross(cc - a);
                let len = normal.length();
                if len <= f32::EPSILON || !len.is_finite() {
                    *slot = (Vec3::ZERO, -1.0); // degenerate: excludes every point
                    continue;
                }
                normal /= len;
                // Orient outwards (away from the centroid).
                if normal.dot(c - a) > 0.0 {
                    normal = -normal;
                }
                *slot = (normal, normal.dot(a));
            }
            planes.push(tp);
        }
        // Boundary faces: faces that appear once.
        let mut faces: std::collections::BTreeMap<[u32; 3], (usize, usize, u32)> =
            std::collections::BTreeMap::new();
        for (ti, t) in tets.iter().enumerate() {
            if !valid(t) {
                continue;
            }
            for k in 0..4 {
                let mut key = face_nodes(t, k);
                key.sort_unstable();
                let entry = faces.entry(key).or_insert((ti, k, 0));
                entry.2 += 1;
            }
        }
        let mut boundary = Vec::new();
        for (&_key, &(ti, k, count)) in &faces {
            if count != 1 {
                continue;
            }
            let (normal, _) = planes[ti][k];
            if normal == Vec3::ZERO {
                continue;
            }
            let p = tets[ti].map(|i| rest[i as usize]);
            let (a, b, c) = face_points(&p, k);
            boundary.push(BoundaryFace {
                centroid: (a + b + c) / 3.0,
                normal,
            });
        }
        Self {
            rest: rest.to_vec(),
            tets,
            centroids,
            boundary,
            planes,
        }
    }

    /// Number of tetrahedra.
    #[must_use]
    pub fn tet_count(&self) -> usize {
        self.tets.len()
    }

    /// Rest centroid of a tetrahedron.
    #[must_use]
    pub fn centroid(&self, tet: usize) -> Option<Vec3> {
        self.centroids.get(tet).copied()
    }

    /// Rest node positions.
    #[must_use]
    pub fn rest_positions(&self) -> &[Vec3] {
        &self.rest
    }

    /// Outward normal of the original boundary face nearest to `p`.
    #[must_use]
    pub fn wall_direction(&self, p: Vec3) -> Option<Vec3> {
        self.boundary
            .iter()
            .min_by(|a, b| {
                a.centroid
                    .distance_squared(p)
                    .total_cmp(&b.centroid.distance_squared(p))
            })
            .map(|f| f.normal)
    }

    /// Parameter interval of the line `origin + t·dir` inside tetrahedron `tet`.
    fn clip(&self, tet: usize, origin: Vec3, dir: Vec3) -> Option<(f32, f32)> {
        let mut t0 = f32::NEG_INFINITY;
        let mut t1 = f32::INFINITY;
        for &(n, d) in &self.planes[tet] {
            if n == Vec3::ZERO {
                return None;
            }
            // Inside: dot(n, origin + t dir) <= d.
            let num = d - n.dot(origin);
            let den = n.dot(dir);
            if den.abs() <= 1e-12 {
                if num < 0.0 {
                    return None;
                }
                continue;
            }
            let t = num / den;
            if den > 0.0 {
                t1 = t1.min(t);
            } else {
                t0 = t0.max(t);
            }
            if t0 > t1 {
                return None;
            }
        }
        (t0.is_finite() && t1.is_finite() && t1 > t0).then_some((t0, t1))
    }

    /// Merged intervals of the line inside the tetrahedra selected by `include`.
    fn intervals(
        &self,
        origin: Vec3,
        dir: Vec3,
        include: impl Fn(usize) -> bool,
    ) -> Vec<(f32, f32)> {
        let mut v: Vec<(f32, f32)> = (0..self.tets.len())
            .filter(|&i| include(i))
            .filter_map(|i| self.clip(i, origin, dir))
            .collect();
        merge(&mut v);
        v
    }

    /// Live tissue length along the segment `a`–`b` (rest configuration), metres.
    #[must_use]
    pub fn live_length_on_segment(&self, a: Vec3, b: Vec3, removed: &[bool]) -> Option<f32> {
        let d = b - a;
        let len = d.length();
        if !(len.is_finite() && len > 0.0) {
            return None;
        }
        let dir = d / len;
        let live = self.intervals(a, dir, |i| !removed.get(i).copied().unwrap_or(false));
        Some(overlap(&live, 0.0, len))
    }

    /// One wall probe through removed tetrahedron `tet`.
    #[must_use]
    pub fn probe(&self, tet: usize, removed: &[bool]) -> Option<WallProbe> {
        let c = self.centroid(tet)?;
        let dir = self.wall_direction(c)?;
        let original = self.intervals(c, dir, |_| true);
        let &(a, b) = original.iter().find(|&&(a, b)| a <= 1e-7 && b >= -1e-7)?;
        let live = self.intervals(c, dir, |i| !removed.get(i).copied().unwrap_or(false));
        Some(WallProbe {
            tet,
            centroid: c,
            direction: dir,
            original_m: b - a,
            live_m: overlap(&live, a, b),
        })
    }

    /// Probes for a set of removed tetrahedra: one line per distinct nearest boundary face
    /// (lines through nearby centroids with the same direction add little), at most
    /// [`MAX_PROBES`], sampled evenly when there are more.
    #[must_use]
    pub fn probes(&self, tets: &[usize], removed: &[bool]) -> Vec<WallProbe> {
        let step = tets.len().div_ceil(MAX_PROBES).max(1);
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for &t in tets.iter().step_by(step) {
            let Some(c) = self.centroid(t) else { continue };
            let Some(dir) = self.wall_direction(c) else {
                continue;
            };
            // Quantise the centroid to 0.1 mm and the direction to 1e-3 to drop duplicates.
            let key = (
                (c * 1.0e4).round().as_ivec3().to_array(),
                (dir * 1.0e3).round().as_ivec3().to_array(),
            );
            if !seen.insert(key) {
                continue;
            }
            if let Some(p) = self.probe(t, removed) {
                out.push(p);
            }
        }
        out
    }
}

fn face_nodes(t: &[u32; 4], k: usize) -> [u32; 3] {
    match k {
        0 => [t[1], t[2], t[3]],
        1 => [t[0], t[2], t[3]],
        2 => [t[0], t[1], t[3]],
        _ => [t[0], t[1], t[2]],
    }
}

fn face_points(p: &[Vec3; 4], k: usize) -> (Vec3, Vec3, Vec3) {
    match k {
        0 => (p[1], p[2], p[3]),
        1 => (p[0], p[2], p[3]),
        2 => (p[0], p[1], p[3]),
        _ => (p[0], p[1], p[2]),
    }
}

/// Sorts and merges overlapping (or touching, within 1 nm) intervals in place.
fn merge(v: &mut Vec<(f32, f32)>) {
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f32, f32)> = Vec::with_capacity(v.len());
    for &(a, b) in v.iter() {
        match out.last_mut() {
            Some(last) if a <= last.1 + 1e-9 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    *v = out;
}

/// Total length of the merged intervals inside `[lo, hi]`.
fn overlap(v: &[(f32, f32)], lo: f32, hi: f32) -> f32 {
    v.iter()
        .map(|&(a, b)| (b.min(hi) - a.max(lo)).max(0.0))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use starkpel_sim::TetMesh;

    fn slab() -> RestGeometry {
        // 4 x 4 x 2 cells, 40 x 40 x 10 mm: a wall 10 mm thick along z.
        let mesh = TetMesh::block([4, 4, 2], Vec3::new(0.04, 0.04, 0.01), Vec3::ZERO)
            .expect("valid block");
        RestGeometry::new(mesh.nodes(), mesh.tets())
    }

    #[test]
    fn full_wall_gives_its_thickness_and_through_cut_gives_zero() {
        let g = slab();
        let n = g.tet_count();
        let none = vec![false; n];
        // Thickness along z through the middle.
        let len = g
            .live_length_on_segment(
                Vec3::new(0.015, 0.015, -0.01),
                Vec3::new(0.015, 0.015, 0.02),
                &none,
            )
            .expect("segment");
        assert!((len - 0.01).abs() < 1e-5, "{len}");
        // Remove the whole column of cells [10, 20] x [10, 20] mm.
        let axis = |c: Vec3| c.x > 0.01 && c.x < 0.02 && c.y > 0.01 && c.y < 0.02;
        let removed: Vec<bool> = (0..n)
            .map(|i| axis(g.centroid(i).unwrap_or(Vec3::ZERO)))
            .collect();
        let tets: Vec<usize> = (0..n).filter(|&i| removed[i]).collect();
        let probes = g.probes(&tets, &removed);
        assert!(!probes.is_empty());
        assert!(probes.iter().all(|p| p.live_m <= 1e-6), "{probes:?}");
        // Remove only the top layer: thickness 5 mm remains on z lines.
        let removed: Vec<bool> = (0..n)
            .map(|i| g.centroid(i).is_some_and(|c| c.z > 0.005 && axis(c)))
            .collect();
        let tets: Vec<usize> = (0..n).filter(|&i| removed[i]).collect();
        let probes = g.probes(&tets, &removed);
        assert!(probes.iter().all(|p| p.live_m > 1e-3), "{probes:?}");
    }
}
