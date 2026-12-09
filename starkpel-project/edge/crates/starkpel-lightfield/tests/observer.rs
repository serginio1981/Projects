//! Observer angle -> view index, checked against the eye positions.

mod common;

use common::{base_params, expected_offsets, Reference, DISTRIBUTIONS};
use starkpel_lightfield::{ClipDepthRange, ViewPlacement, ViewRig, ViewRigParams, ViewSpacing};

const VIEW_COUNTS: [u32; 6] = [1, 2, 3, 8, 9, 45];

fn configurations() -> Vec<ViewRigParams> {
    let mut all = Vec::new();
    for (spacing, placement) in DISTRIBUTIONS {
        for view_count in VIEW_COUNTS {
            for cone_deg in [12.0_f32, 40.0, 110.0] {
                all.push(ViewRigParams {
                    view_count,
                    view_cone_rad: cone_deg.to_radians(),
                    spacing,
                    placement,
                    ..base_params()
                });
            }
        }
    }
    all
}

#[test]
fn an_observer_at_the_eye_of_a_view_gets_that_view() {
    for params in configurations() {
        let rig = ViewRig::new(params).expect("valid parameters");
        let reference = Reference::from_params(&params);
        let offsets = expected_offsets(&params);
        for view in rig.views(ClipDepthRange::ZeroToOne) {
            // Through the angle reported with the view...
            assert_eq!(rig.view_for_observer_angle(view.angle_rad), Some(view.index));
            // ...and through world-space geometry: the angle between the
            // display axis and the direction focal-plane centre -> eye.
            let to_eye = reference.eye(offsets[view.index as usize]) - reference.focal_center();
            let angle = to_eye.dot(reference.right).atan2(to_eye.dot(reference.back));
            // The outermost eyes of an edge-aligned rig sit exactly on the
            // closed cone edge; nudge by one f32 rounding so that the cast
            // cannot push the angle outside.
            let half = params.view_cone_rad / 2.0;
            let angle = (angle as f32).clamp(-half, half);
            assert_eq!(
                rig.view_for_observer_angle(angle),
                Some(view.index),
                "{:?}/{:?}, {} views",
                params.spacing,
                params.placement,
                params.view_count
            );
        }
    }
}

#[test]
fn the_observer_gets_the_nearest_eye() {
    for params in configurations() {
        let rig = ViewRig::new(params).expect("valid parameters");
        let offsets = expected_offsets(&params);
        let d = f64::from(params.focal_distance_m);
        let half = f64::from(params.view_cone_rad) / 2.0;
        // Coordinate in which "nearest" is measured.
        let coordinate = |angle: f64| match params.spacing {
            ViewSpacing::EqualAngle => angle,
            ViewSpacing::EqualOffset => d * angle.tan(),
        };
        let eyes: Vec<f64> = offsets
            .iter()
            .map(|&offset| coordinate((offset / d).atan()))
            .collect();
        let scale = coordinate(half);

        let steps = 4000;
        let mut previous = 0;
        let mut seen = vec![false; params.view_count as usize];
        for step in 0..=steps {
            let angle = (-half + 2.0 * half * f64::from(step) / f64::from(steps)) as f32;
            let angle = angle.clamp(-params.view_cone_rad / 2.0, params.view_cone_rad / 2.0);
            let index = rig
                .view_for_observer_angle(angle)
                .expect("angle inside the cone");
            assert!(index < params.view_count);
            let here = coordinate(f64::from(angle));
            let chosen = (eyes[index as usize] - here).abs();
            let best = eyes
                .iter()
                .map(|eye| (eye - here).abs())
                .fold(f64::INFINITY, f64::min);
            // Equal up to rounding; this only matters within 1e-9 of a tie.
            assert!(
                chosen <= best + 1e-9 * scale,
                "angle {angle}: view {index} is not the nearest eye"
            );
            // Sweeping left to right never goes back to a lower index.
            assert!(index >= previous);
            previous = index;
            seen[index as usize] = true;
        }
        assert!(seen.iter().all(|&s| s), "every view is reachable");
    }
}

#[test]
fn zone_edges_partition_the_cone_consistently_with_the_lookup() {
    for params in configurations() {
        let rig = ViewRig::new(params).expect("valid parameters");
        let edges = rig.observer_zone_edges_rad();
        let n = params.view_count as usize;
        let half = params.view_cone_rad / 2.0;
        assert_eq!(edges.len(), n + 1);
        assert_eq!(edges[0], -half);
        assert_eq!(edges[n], half);
        for i in 0..n {
            let (low, high) = (f64::from(edges[i]), f64::from(edges[i + 1]));
            assert!(low < high, "zone {i} is empty");
            // Midpoint and points just inside both edges of the zone.
            for t in [1.0e-3, 0.5, 1.0 - 1.0e-3] {
                let angle = (low + (high - low) * t) as f32;
                assert_eq!(
                    rig.view_for_observer_angle(angle),
                    Some(i as u32),
                    "{:?}/{:?}, {n} views, zone {i}, t {t}",
                    params.spacing,
                    params.placement
                );
            }
        }
        // Zone widths: all equal for zone-centred rigs; half-width outer
        // zones for edge-aligned rigs (in the equally spaced coordinate).
        if n >= 3 {
            let d = f64::from(params.focal_distance_m);
            let coordinate = |angle: f32| match params.spacing {
                ViewSpacing::EqualAngle => f64::from(angle),
                ViewSpacing::EqualOffset => d * f64::from(angle).tan(),
            };
            let width = |i: usize| coordinate(edges[i + 1]) - coordinate(edges[i]);
            let inner = width(1);
            let tolerance = 1.0e-5 * inner;
            for i in 1..n - 1 {
                assert!((width(i) - inner).abs() <= tolerance);
            }
            let outer_ratio = match params.placement {
                ViewPlacement::EdgeAligned => 0.5,
                ViewPlacement::ZoneCentered => 1.0,
            };
            assert!((width(0) - outer_ratio * inner).abs() <= tolerance);
            assert!((width(n - 1) - outer_ratio * inner).abs() <= tolerance);
        }
    }
}

#[test]
fn observers_outside_the_cone_get_no_view() {
    for params in configurations() {
        let rig = ViewRig::new(params).expect("valid parameters");
        let half = params.view_cone_rad / 2.0;
        // The cone is closed: its edges belong to the outermost views.
        assert_eq!(rig.view_for_observer_angle(-half), Some(0));
        assert_eq!(
            rig.view_for_observer_angle(half),
            Some(params.view_count - 1)
        );
        // One f32 step outside is already outside.
        let just_outside = f32::from_bits(half.to_bits() + 1);
        for angle in [
            just_outside,
            -just_outside,
            half * 1.5,
            -half * 1.5,
            std::f32::consts::FRAC_PI_2,
            -std::f32::consts::FRAC_PI_2,
            std::f32::consts::PI,
            10.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
        ] {
            assert_eq!(rig.view_for_observer_angle(angle), None, "angle {angle}");
        }
    }
}

#[test]
fn positive_angles_are_on_the_side_of_positive_offsets() {
    let params = ViewRigParams {
        view_count: 8,
        ..base_params()
    };
    let rig = ViewRig::new(params).expect("valid parameters");
    let views = rig.views(ClipDepthRange::ZeroToOne);
    let quarter = params.view_cone_rad / 4.0;
    let right = rig.view_for_observer_angle(quarter).expect("inside");
    let left = rig.view_for_observer_angle(-quarter).expect("inside");
    assert!(views[right as usize].offset_m > 0.0);
    assert!(views[left as usize].offset_m < 0.0);
    assert_eq!(left + right, params.view_count - 1);
}
