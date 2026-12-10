//! Geometric predicates and helpers.
//!
//! Everything here is evaluated in `f64` from the `f32` simulation state. The extra precision
//! is used only for queries and topology decisions (which tetrahedra to remove); the simulated
//! state itself stays in `f32`. All functions are pure and deterministic.

use glam::DVec3;

/// Local node indices of the four faces of a tetrahedron, oriented so that the normal
/// `(b - a) x (c - a)` points away from the opposite node when the tetrahedron has positive
/// volume. Face `k` is opposite local node `k`.
pub(crate) const TET_FACES: [[usize; 3]; 4] = [[1, 2, 3], [0, 3, 2], [0, 1, 3], [0, 2, 1]];

/// Local node indices of the six edges of a tetrahedron.
pub(crate) const TET_EDGES: [[usize; 2]; 6] = [[0, 1], [0, 2], [0, 3], [1, 2], [1, 3], [2, 3]];

/// Signed volume of the tetrahedron `(p0, p1, p2, p3)`; positive when `p3` lies on the side
/// of the triangle `(p0, p1, p2)` pointed to by `(p1 - p0) x (p2 - p0)`.
pub(crate) fn signed_volume(p0: DVec3, p1: DVec3, p2: DVec3, p3: DVec3) -> f64 {
    (p1 - p0).cross(p2 - p0).dot(p3 - p0) / 6.0
}

/// Returns `true` when the closed segment `p..q` crosses the closed triangle `(a, b, c)`.
///
/// Segments parallel to the triangle plane (including coplanar ones) and degenerate
/// triangles never count as crossing.
pub(crate) fn segment_hits_triangle(p: DVec3, q: DVec3, a: DVec3, b: DVec3, c: DVec3) -> bool {
    // Inclusive margin so that a segment through an edge shared by two triangles is not lost
    // to rounding between them.
    const TOL: f64 = 1.0e-12;
    let dir = q - p;
    let e1 = b - a;
    let e2 = c - a;
    let h = dir.cross(e2);
    let det = e1.dot(h);
    let scale = e1.length() * e2.length() * dir.length();
    if det.is_nan() || det.abs() <= 1.0e-14 * scale {
        return false;
    }
    let inv = 1.0 / det;
    let s = p - a;
    let u = inv * s.dot(h);
    if !(-TOL..=1.0 + TOL).contains(&u) {
        return false;
    }
    let qv = s.cross(e1);
    let v = inv * dir.dot(qv);
    if v < -TOL || u + v > 1.0 + TOL {
        return false;
    }
    let t = inv * e2.dot(qv);
    (-TOL..=1.0 + TOL).contains(&t)
}

/// Closest point to `p` on the closed triangle `(a, b, c)` (region-based method: the point is
/// classified against the vertex, edge and face regions of the triangle).
pub(crate) fn closest_point_on_triangle(p: DVec3, a: DVec3, b: DVec3, c: DVec3) -> DVec3 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let denom = d1 - d3;
        return if denom > 0.0 {
            a + ab * (d1 / denom)
        } else {
            a
        };
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let denom = d2 - d6;
        return if denom > 0.0 {
            a + ac * (d2 / denom)
        } else {
            a
        };
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let denom = (d4 - d3) + (d5 - d6);
        return if denom > 0.0 {
            b + (c - b) * ((d4 - d3) / denom)
        } else {
            b
        };
    }
    let sum = va + vb + vc;
    if sum == 0.0 || !sum.is_finite() {
        // Degenerate (zero-area) triangle that escaped the edge regions: fall back to a vertex.
        return a;
    }
    let v = vb / sum;
    let w = vc / sum;
    a + ab * v + ac * w
}

/// Parameter interval `[t_in, t_out]` (with `t_in >= 0`) in which the ray `o + t d` is inside
/// the tetrahedron `p`, or `None` when the ray misses it or only grazes it.
///
/// Works for inverted tetrahedra too (the face orientation follows the sign of the volume).
pub(crate) fn ray_tet_interval(o: DVec3, d: DVec3, p: [DVec3; 4]) -> Option<(f64, f64)> {
    let vol6 = (p[1] - p[0]).cross(p[2] - p[0]).dot(p[3] - p[0]);
    if vol6 == 0.0 || !vol6.is_finite() {
        return None;
    }
    let sign = if vol6 > 0.0 { 1.0 } else { -1.0 };
    let mut t_in = 0.0_f64;
    let mut t_out = f64::INFINITY;
    for face in TET_FACES {
        let a = p[face[0]];
        let n = (p[face[1]] - a).cross(p[face[2]] - a) * sign;
        let dist = n.dot(o - a);
        let denom = n.dot(d);
        if denom == 0.0 {
            if dist > 0.0 {
                return None;
            }
            continue;
        }
        let t = -dist / denom;
        if denom < 0.0 {
            if t > t_in {
                t_in = t;
            }
        } else if t < t_out {
            t_out = t;
        }
        if t_in >= t_out {
            return None;
        }
    }
    if t_out.is_finite() {
        Some((t_in, t_out))
    } else {
        None
    }
}

/// Packs boolean flags into a bitmap: flag `i` goes to bit `i % 8` (least significant bit
/// first) of byte `i / 8`. Unused bits of the last byte are zero.
///
/// This is the packing of the removed-tetrahedron bitmap of the state hash
/// ([`crate::state_hash_of`]) and of the bitmaps of a [`crate::Snapshot`].
pub fn pack_bits(flags: &[bool]) -> Vec<u8> {
    let mut out = vec![0u8; flags.len().div_ceil(8)];
    for (i, &flag) in flags.iter().enumerate() {
        if flag {
            out[i / 8] |= 1 << (i % 8);
        }
    }
    out
}

/// Inverse of [`pack_bits`]. Returns `None` when the byte length does not match `count` or a
/// padding bit is set.
pub fn unpack_bits(bytes: &[u8], count: usize) -> Option<Vec<bool>> {
    if bytes.len() != count.div_ceil(8) {
        return None;
    }
    let flags: Vec<bool> = (0..count)
        .map(|i| bytes[i / 8] & (1 << (i % 8)) != 0)
        .collect();
    if pack_bits(&flags) != bytes {
        return None;
    }
    Some(flags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{Rng, SeedableRng};
    use rand_chacha::ChaCha8Rng;

    fn v(x: f64, y: f64, z: f64) -> DVec3 {
        DVec3::new(x, y, z)
    }

    #[test]
    fn signed_volume_of_unit_corner_tet() {
        let vol = signed_volume(v(0., 0., 0.), v(1., 0., 0.), v(0., 1., 0.), v(0., 0., 1.));
        assert!((vol - 1.0 / 6.0).abs() < 1e-15);
        let flipped = signed_volume(v(0., 0., 0.), v(0., 1., 0.), v(1., 0., 0.), v(0., 0., 1.));
        assert!((flipped + 1.0 / 6.0).abs() < 1e-15);
    }

    #[test]
    fn tet_faces_point_outwards_for_positive_tets() {
        let p = [v(0., 0., 0.), v(1., 0., 0.), v(0., 1., 0.), v(0., 0., 1.)];
        assert!(signed_volume(p[0], p[1], p[2], p[3]) > 0.0);
        for (k, face) in TET_FACES.iter().enumerate() {
            let a = p[face[0]];
            let n = (p[face[1]] - a).cross(p[face[2]] - a);
            // The opposite node must be behind the face.
            assert!(n.dot(p[k] - a) < 0.0, "face {k} is not outward");
            assert!(!face.contains(&k));
        }
    }

    #[test]
    fn segment_triangle_basic_cases() {
        let (a, b, c) = (v(0., 0., 0.), v(1., 0., 0.), v(0., 1., 0.));
        // Crossing through the interior.
        assert!(segment_hits_triangle(
            v(0.2, 0.2, -1.),
            v(0.2, 0.2, 1.),
            a,
            b,
            c
        ));
        // Stops short of the plane.
        assert!(!segment_hits_triangle(
            v(0.2, 0.2, -1.),
            v(0.2, 0.2, -0.1),
            a,
            b,
            c
        ));
        // Crosses the plane outside the triangle.
        assert!(!segment_hits_triangle(
            v(0.8, 0.8, -1.),
            v(0.8, 0.8, 1.),
            a,
            b,
            c
        ));
        // Parallel to the plane.
        assert!(!segment_hits_triangle(
            v(0.2, 0.2, 0.5),
            v(0.4, 0.2, 0.5),
            a,
            b,
            c
        ));
        // Coplanar.
        assert!(!segment_hits_triangle(
            v(0.1, 0.1, 0.),
            v(0.3, 0.3, 0.),
            a,
            b,
            c
        ));
        // Degenerate triangle.
        assert!(!segment_hits_triangle(
            v(0.2, 0.2, -1.),
            v(0.2, 0.2, 1.),
            a,
            a,
            c
        ));
        // Endpoint exactly on the triangle counts (closed segment).
        assert!(segment_hits_triangle(
            v(0.2, 0.2, 0.),
            v(0.2, 0.2, 1.),
            a,
            b,
            c
        ));
    }

    #[test]
    fn segment_through_shared_diagonal_hits_at_least_one_half() {
        // Quad (0,0)-(1,0)-(1,1)-(0,1) split along (0,0)-(1,1).
        let q = [v(0., 0., 0.), v(1., 0., 0.), v(1., 1., 0.), v(0., 1., 0.)];
        let mut rng = ChaCha8Rng::seed_from_u64(7);
        for _ in 0..2000 {
            let s: f64 = rng.gen_range(0.0..1.0);
            let p0 = v(s, s, -rng.gen_range(0.1..2.0));
            let p1 = v(s, s, rng.gen_range(0.1..2.0));
            let hit = segment_hits_triangle(p0, p1, q[0], q[1], q[2])
                || segment_hits_triangle(p0, p1, q[0], q[2], q[3]);
            assert!(hit, "segment through the diagonal at s={s} was lost");
        }
    }

    /// Brute-force reference: minimum distance over a dense barycentric sampling.
    fn sampled_distance(p: DVec3, a: DVec3, b: DVec3, c: DVec3) -> f64 {
        let n = 200;
        let mut best = f64::INFINITY;
        for i in 0..=n {
            for j in 0..=(n - i) {
                let u = i as f64 / n as f64;
                let w = j as f64 / n as f64;
                let q = a + (b - a) * u + (c - a) * w;
                best = best.min((p - q).length());
            }
        }
        best
    }

    #[test]
    fn closest_point_matches_brute_force_sampling() {
        let mut rng = ChaCha8Rng::seed_from_u64(11);
        let mut r = |s: f64| {
            v(
                rng.gen_range(-s..s),
                rng.gen_range(-s..s),
                rng.gen_range(-s..s),
            )
        };
        for _ in 0..200 {
            let (a, b, c) = (r(1.0), r(1.0), r(1.0));
            let p = r(2.0);
            let q = closest_point_on_triangle(p, a, b, c);
            let exact = (p - q).length();
            let sampled = sampled_distance(p, a, b, c);
            // The sampled minimum can only be larger, by at most the sample spacing.
            let spacing = ((b - a).length() + (c - a).length()) / 200.0;
            assert!(
                exact <= sampled + 1e-12,
                "exact {exact} > sampled {sampled}"
            );
            assert!(
                sampled - exact <= spacing,
                "exact {exact} far below sampled {sampled}"
            );
            // The returned point must lie on the triangle plane and inside it.
            let n = (b - a).cross(c - a).normalize();
            assert!(n.dot(q - a).abs() < 1e-9);
        }
    }

    #[test]
    fn closest_point_handles_degenerate_triangles() {
        let a = v(0.3, 0.1, 0.2);
        let q = closest_point_on_triangle(v(1., 1., 1.), a, a, a);
        assert!(q.is_finite());
        assert_eq!(q, a);
        let q =
            closest_point_on_triangle(v(0.5, 1., 0.), v(0., 0., 0.), v(1., 0., 0.), v(2., 0., 0.));
        assert!(q.is_finite());
        assert!((q - v(0.5, 0., 0.)).length() < 1e-12);
    }

    #[test]
    fn ray_tet_interval_through_corner_tet() {
        let p = [v(0., 0., 0.), v(1., 0., 0.), v(0., 1., 0.), v(0., 0., 1.)];
        // Along +z through (0.2, 0.2): enters at z = 0, leaves at the slanted face z = 0.6.
        let (t0, t1) = ray_tet_interval(v(0.2, 0.2, -1.0), v(0., 0., 1.), p).unwrap();
        assert!((t0 - 1.0).abs() < 1e-12 && (t1 - 1.6).abs() < 1e-12);
        // Same result for the inverted tetrahedron.
        let inv = [p[0], p[2], p[1], p[3]];
        let (t0, t1) = ray_tet_interval(v(0.2, 0.2, -1.0), v(0., 0., 1.), inv).unwrap();
        assert!((t0 - 1.0).abs() < 1e-12 && (t1 - 1.6).abs() < 1e-12);
        // Origin inside: interval starts at zero.
        let (t0, t1) = ray_tet_interval(v(0.2, 0.2, 0.1), v(0., 0., 1.), p).unwrap();
        assert!(t0 == 0.0 && (t1 - 0.5).abs() < 1e-12);
        // Pointing away, missing, and behind the origin.
        assert!(ray_tet_interval(v(0.2, 0.2, -1.0), v(0., 0., -1.), p).is_none());
        assert!(ray_tet_interval(v(2.0, 2.0, -1.0), v(0., 0., 1.), p).is_none());
        assert!(ray_tet_interval(v(0.2, 0.2, 5.0), v(0., 0., 1.), p).is_none());
    }

    #[test]
    fn bit_packing_is_lsb_first() {
        let mut flags = vec![false; 19];
        flags[0] = true;
        flags[9] = true;
        flags[18] = true;
        let bytes = pack_bits(&flags);
        assert_eq!(bytes, vec![0b0000_0001, 0b0000_0010, 0b0000_0100]);
        assert_eq!(unpack_bits(&bytes, 19).unwrap(), flags);
        assert!(
            unpack_bits(&bytes, 25).is_none(),
            "wrong length must be rejected"
        );
        assert!(
            unpack_bits(&[0, 0, 0b1000_0000], 19).is_none(),
            "padding bit set"
        );
        assert_eq!(pack_bits(&[]), Vec::<u8>::new());
    }
}
