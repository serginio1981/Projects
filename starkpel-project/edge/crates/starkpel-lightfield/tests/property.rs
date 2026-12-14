//! Property test over pseudo-random parameters with a fixed seed.
//!
//! For every generated rig: all outputs are finite, focal-plane points do not
//! move between views, and points in front of / behind the focal plane shift
//! in opposite directions, monotonically with the view index. Tolerances are
//! the rounding bounds of `common`, evaluated for each case.

mod common;

use common::{
    assert_close, exact_ndc_depth, expected_offsets, ndc, ndc_bound, Reference, CLIP_RANGES, SAFETY,
};
use glam::{Quat, Vec3};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use starkpel_lightfield::{RigPose, ViewPlacement, ViewRig, ViewRigParams, ViewSpacing};

/// Fixed seed: the test is deterministic.
const SEED: u64 = 0x5354_4152_4B50_454C;
const CASES: usize = 500;
const POINTS_PER_CASE: usize = 6;

/// Parameter ranges are those of a plausible table-top display, wide enough
/// to cover narrow and wide cones, portrait and landscape windows, and rigs
/// placed anywhere within a few metres of the world origin.
fn random_params(rng: &mut ChaCha8Rng) -> ViewRigParams {
    let focal_distance_m = rng.gen_range(0.3_f32..3.0);
    // Random rotation as a non-normalised quaternion (the crate normalises).
    let orientation = loop {
        let q: [f32; 4] = std::array::from_fn(|_| rng.gen_range(-1.0_f32..1.0));
        if q.iter().map(|c| c * c).sum::<f32>() > 0.01 {
            let scale = rng.gen_range(0.1_f32..10.0);
            break Quat::from_xyzw(q[0] * scale, q[1] * scale, q[2] * scale, q[3] * scale);
        }
    };
    ViewRigParams {
        view_count: if rng.gen_bool(0.1) {
            1
        } else {
            rng.gen_range(2..=48)
        },
        view_cone_rad: rng.gen_range(10.0_f32..120.0).to_radians(),
        focal_distance_m,
        vertical_fov_rad: rng.gen_range(10.0_f32..90.0).to_radians(),
        aspect_ratio: rng.gen_range(0.5_f32..2.5),
        near_m: focal_distance_m * rng.gen_range(0.05_f32..0.5),
        far_m: focal_distance_m * rng.gen_range(2.5_f32..20.0),
        center_pose: RigPose {
            position: Vec3::new(
                rng.gen_range(-2.0_f32..2.0),
                rng.gen_range(-2.0_f32..2.0),
                rng.gen_range(-2.0_f32..2.0),
            ),
            orientation,
        },
        spacing: if rng.gen_bool(0.5) {
            ViewSpacing::EqualAngle
        } else {
            ViewSpacing::EqualOffset
        },
        placement: if rng.gen_bool(0.5) {
            ViewPlacement::EdgeAligned
        } else {
            ViewPlacement::ZoneCentered
        },
    }
}

#[test]
fn random_rigs_are_finite_and_keep_the_focal_plane_and_parallax_invariants() {
    let mut rng = ChaCha8Rng::seed_from_u64(SEED);
    let mut single_view_cases = 0;
    let mut multi_view_cases = 0;
    let mut adjacent_pairs = 0_u64;
    // Largest observed |error| / tolerance on the focal plane, and smallest
    // |parallax step| / tolerance: the first must stay below 1 for the test
    // to pass, the second shows the sign checks are far from the noise.
    let mut worst_focal_ratio = 0.0_f64;
    let mut smallest_step_ratio = f64::INFINITY;

    for case in 0..CASES {
        let params = random_params(&mut rng);
        let rig = ViewRig::new(params)
            .unwrap_or_else(|error| panic!("case {case}: {params:?} rejected: {error}"));
        let reference = Reference::from_params(&params);
        let offsets = expected_offsets(&params);
        if params.view_count == 1 {
            single_view_cases += 1;
        } else {
            multi_view_cases += 1;
        }

        // Rig-level outputs are finite and ordered.
        assert!(rig.focal_plane_center().is_finite(), "case {case}");
        let half_size = rig.focal_plane_half_size_m();
        assert!(
            half_size.is_finite() && half_size.x > 0.0 && half_size.y > 0.0,
            "case {case}"
        );
        let edges = rig.observer_zone_edges_rad();
        assert_eq!(edges.len(), params.view_count as usize + 1, "case {case}");
        assert!(edges.iter().all(|edge| edge.is_finite()), "case {case}");
        assert!(
            edges.windows(2).all(|pair| pair[0] < pair[1]),
            "case {case}"
        );
        // What the rig describes passes the contract checks of `validate`.
        for clip_depth in CLIP_RANGES {
            assert_eq!(rig.describe(clip_depth).validate(), Ok(()), "case {case}");
        }

        // Sample points, as fractions of the window and of the focal distance.
        let focal_points: Vec<(f64, f64)> = (0..POINTS_PER_CASE)
            .map(|_| (rng.gen_range(-1.5..1.5), rng.gen_range(-1.5..1.5)))
            .collect();
        let parallax_points: Vec<(f64, f64, f64)> = (0..POINTS_PER_CASE)
            .map(|i| {
                // near <= 0.5 d and far >= 2.5 d, so both ranges are visible.
                let depth_factor = if i % 2 == 0 {
                    rng.gen_range(0.55..0.85)
                } else {
                    rng.gen_range(1.2..2.4)
                };
                (
                    rng.gen_range(-1.0..1.0),
                    rng.gen_range(-1.0..1.0),
                    depth_factor,
                )
            })
            .collect();

        for clip_depth in CLIP_RANGES {
            let views = rig.views(clip_depth);
            assert_eq!(views.len(), params.view_count as usize, "case {case}");
            for (i, view) in views.iter().enumerate() {
                assert_eq!(view.index as usize, i, "case {case}");
                assert!(view.offset_m.is_finite(), "case {case} view {i}: offset");
                assert!(view.angle_rad.is_finite(), "case {case} view {i}: angle");
                assert!(view.view.is_finite(), "case {case} view {i}: view matrix");
                assert!(
                    view.projection.is_finite(),
                    "case {case} view {i}: projection"
                );
                assert_eq!(rig.view(view.index, clip_depth), Some(*view));
                assert_eq!(
                    rig.view_for_observer_angle(view.angle_rad),
                    Some(view.index),
                    "case {case} view {i}: observer at the eye"
                );
            }
            assert!(
                views
                    .windows(2)
                    .all(|pair| pair[0].offset_m < pair[1].offset_m),
                "case {case}: offsets must increase with the index"
            );

            // Invariant 1: the focal plane is fixed on screen in every view.
            for &(fx, fy) in &focal_points {
                let world =
                    reference.rig_point(fx * reference.half_w, fy * reference.half_h, reference.d);
                let expected_z = exact_ndc_depth(&reference, reference.d, clip_depth);
                let first = ndc(&views[0], world);
                let first_bound = ndc_bound(&reference, world, offsets[0], clip_depth);
                for (view, &offset) in views.iter().zip(&offsets) {
                    let got = ndc(view, world);
                    assert!(got.is_finite(), "case {case} view {}: ndc", view.index);
                    let bound = ndc_bound(&reference, world, offset, clip_depth);
                    let what = format!(
                        "case {case} view {} focal point ({fx:.3}, {fy:.3})",
                        view.index
                    );
                    assert_close(got.x, fx, SAFETY * bound.x, &format!("{what}: ndc x"));
                    assert_close(got.y, fy, SAFETY * bound.y, &format!("{what}: ndc y"));
                    assert_close(
                        got.z,
                        expected_z,
                        SAFETY * bound.z,
                        &format!("{what}: ndc z"),
                    );
                    assert_close(
                        got.x,
                        first.x,
                        SAFETY * (bound.x + first_bound.x),
                        &format!("{what}: ndc x vs view 0"),
                    );
                    assert_close(
                        got.y,
                        first.y,
                        SAFETY * (bound.y + first_bound.y),
                        &format!("{what}: ndc y vs view 0"),
                    );
                    worst_focal_ratio = worst_focal_ratio
                        .max((got.x - fx).abs() / (SAFETY * bound.x))
                        .max((got.y - fy).abs() / (SAFETY * bound.y));
                }
            }

            // Invariant 2: opposite, monotonic parallax off the focal plane.
            for &(fx, fy, depth_factor) in &parallax_points {
                let depth = depth_factor * reference.d;
                let world =
                    reference.rig_point(fx * reference.half_w, fy * reference.half_h, depth);
                for pair in views.windows(2) {
                    let (a, b) = (&pair[0], &pair[1]);
                    let (sa, sb) = (offsets[a.index as usize], offsets[b.index as usize]);
                    let (na, nb) = (ndc(a, world), ndc(b, world));
                    assert!(na.is_finite() && nb.is_finite(), "case {case}: ndc");
                    let tolerance = SAFETY
                        * (ndc_bound(&reference, world, sa, clip_depth).x
                            + ndc_bound(&reference, world, sb, clip_depth).x);
                    let step = nb.x - na.x;
                    let what = format!(
                        "case {case} views {}->{} depth factor {depth_factor:.3}",
                        a.index, b.index
                    );
                    if depth_factor > 1.0 {
                        assert!(step > tolerance, "{what}: step {step:e} must be positive");
                    } else {
                        assert!(step < -tolerance, "{what}: step {step:e} must be negative");
                    }
                    let expected = (sb - sa) * (1.0 - reference.d / depth) / reference.half_w;
                    assert_close(step, expected, tolerance, &format!("{what}: disparity"));
                    smallest_step_ratio = smallest_step_ratio.min(step.abs() / tolerance);
                    adjacent_pairs += 1;
                }
            }
        }
    }

    // The generator must exercise both the degenerate and the general case.
    assert!(
        single_view_cases >= 10,
        "only {single_view_cases} single-view cases"
    );
    assert!(
        multi_view_cases >= 400,
        "only {multi_view_cases} multi-view cases"
    );
    assert!(adjacent_pairs > 100_000);
    assert!(worst_focal_ratio < 1.0);
    assert!(smallest_step_ratio > 1.0);
    println!(
        "property test: {CASES} cases ({single_view_cases} single-view), \
         {adjacent_pairs} adjacent view pairs; largest focal-plane error / tolerance = \
         {worst_focal_ratio:.3}; smallest parallax step / tolerance = {smallest_step_ratio:.1}"
    );
}
