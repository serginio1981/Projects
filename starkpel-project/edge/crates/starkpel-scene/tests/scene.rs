//! Scene state: transforms, clip plane, measurements, annotations, mode and tool, landmark
//! queries, A/B alternatives and the `scene_state` pieces. Expected values are worked out by
//! hand in the comments.

mod common;

use common::{close, phantom};
use glam::{Quat, Vec3};
use starkpel_core::command::SnapshotSlot;
use starkpel_core::common::{
    AnnotationKind, CommandRejectReason, DestructiveTool, MeasurementKind, MeasurementUnit, Mode,
    Tool, Transform,
};
use starkpel_core::ids::Slug;
use starkpel_core::math::Similarity;
use starkpel_core::Validate;
use starkpel_scene::{
    point_distance_mm, polyline_length_mm, AlternativeSummary, Alternatives, CaseData, CyclePlayer,
    LandmarkMinDistance, Margin, MeasureContext, ModelTransform, Probe, ScaleLimits, SceneError,
    SceneState,
};

const TOL_M: f64 = 1e-8;

fn case() -> CaseData {
    phantom("scene-case").load().unwrap()
}

fn ctx() -> MeasureContext {
    MeasureContext {
        mode: Mode::Function,
        phase: 0.0,
        topology_version: 0,
        tick: 10,
    }
}

fn identity() -> Transform {
    Transform {
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: 1.0,
    }
}

fn approx(a: Vec3, b: Vec3, tol: f32) -> bool {
    (a - b).length() <= tol
}

// ---- transforms --------------------------------------------------------------------------------

#[test]
fn table_case_round_trip() {
    let mut t = ModelTransform::new(&Transform::DEFAULT_MODEL, ScaleLimits::DEFAULT).unwrap();
    t.rotate_about(
        Quat::from_rotation_y(0.7) * Quat::from_rotation_x(-0.3),
        Vec3::new(0.1, 0.2, 0.0),
    )
    .unwrap();
    t.scale_about(1.8, Vec3::new(0.0, 0.15, 0.0)).unwrap();
    t.translate(Vec3::new(-0.02, 0.01, 0.05)).unwrap();
    for p in [
        Vec3::ZERO,
        Vec3::new(0.03, -0.02, 0.01),
        Vec3::new(-0.1, 0.25, 0.4),
    ] {
        let back = t.table_to_case(t.case_to_table(p));
        assert!(approx(back, p, 1e-6), "{p} -> {back}");
        let back = t.case_to_table(t.table_to_case(p));
        assert!(approx(back, p, 1e-6));
    }
    let d = Vec3::new(0.0, 0.0, 1.0);
    assert!(approx(
        t.table_direction_to_case(t.case_direction_to_table(d)),
        d,
        1e-6
    ));
}

#[test]
fn known_transform_by_hand() {
    // Rotation of 90 degrees about +y, scale 2, translation (0, 0.15, 0):
    // case (0.01, 0, 0) -> scaled (0.02, 0, 0) -> rotated (0, 0, -0.02) -> (0, 0.15, -0.02).
    let mut t = ModelTransform::new(&identity(), ScaleLimits::DEFAULT).unwrap();
    t.set(
        Similarity::new(
            Vec3::new(0.0, 0.15, 0.0),
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            2.0,
        )
        .unwrap(),
    )
    .unwrap();
    let p = t.case_to_table(Vec3::new(0.01, 0.0, 0.0));
    assert!(approx(p, Vec3::new(0.0, 0.15, -0.02), 1e-7), "{p}");
    let c = t.table_to_case(Vec3::new(0.0, 0.15, -0.02));
    assert!(approx(c, Vec3::new(0.01, 0.0, 0.0), 1e-7), "{c}");
}

#[test]
fn scale_limits_are_enforced() {
    assert!(ScaleLimits::new(0.0, 1.0).is_err());
    assert!(ScaleLimits::new(2.0, 1.0).is_err());
    assert!(ScaleLimits::new(0.5, 1001.0).is_err());
    assert!(ScaleLimits::new(f32::NAN, 1.0).is_err());
    let limits = ScaleLimits::new(0.5, 2.0).unwrap();
    let mut t = ModelTransform::new(&identity(), limits).unwrap();

    let out = t.scale_about(1.5, Vec3::ZERO).unwrap();
    assert!(!out.clamped);
    assert!(close(f64::from(t.current().scale), 1.5, 1e-6));
    // 1.5 × 3 = 4.5 > 2: clamped to 2, factor actually applied 4/3.
    let out = t.scale_about(3.0, Vec3::ZERO).unwrap();
    assert!(out.clamped);
    assert!(close(f64::from(out.applied_factor), 2.0 / 1.5, 1e-6));
    assert_eq!(t.current().scale, 2.0);
    let out = t.scale_about(0.01, Vec3::ZERO).unwrap();
    assert!(out.clamped);
    assert_eq!(t.current().scale, 0.5);

    for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert!(t.scale_about(bad, Vec3::ZERO).is_err(), "{bad}");
    }
    assert_eq!(t.current().scale, 0.5, "refused scalings change nothing");

    // Scaling about a pivot keeps the pivot fixed.
    let mut t = ModelTransform::new(&identity(), ScaleLimits::DEFAULT).unwrap();
    let pivot = Vec3::new(0.05, 0.1, 0.0);
    let case_pivot = t.table_to_case(pivot);
    t.scale_about(2.0, pivot).unwrap();
    assert!(approx(t.case_to_table(case_pivot), pivot, 1e-7));

    // `set` refuses a scale outside the limits; a default outside them is clamped and flagged.
    let mut t = ModelTransform::new(&identity(), limits).unwrap();
    assert!(matches!(
        t.set(Similarity::new(Vec3::ZERO, Quat::IDENTITY, 3.0).unwrap()),
        Err(SceneError::ScaleOutOfLimits(_))
    ));
    let big = Transform {
        scale: 5.0,
        ..identity()
    };
    let t = ModelTransform::new(&big, limits).unwrap();
    assert!(t.default_was_clamped());
    assert_eq!(t.current().scale, 2.0);
}

#[test]
fn composition_and_reset() {
    let mut t = ModelTransform::new(&Transform::DEFAULT_MODEL, ScaleLimits::DEFAULT).unwrap();
    let start = t.current();
    let d1 = Similarity::new(Vec3::new(0.01, 0.0, 0.0), Quat::from_rotation_z(0.4), 1.2).unwrap();
    let d2 = Similarity::new(Vec3::new(0.0, -0.02, 0.0), Quat::from_rotation_x(-0.2), 0.9).unwrap();
    t.compose(&d1).unwrap();
    t.compose(&d2).unwrap();
    let p = Vec3::new(0.02, -0.01, 0.03);
    let expected = d2.transform_point(d1.transform_point(start.transform_point(p)));
    assert!(approx(t.case_to_table(p), expected, 1e-6));

    // Rotation about a pivot keeps the pivot fixed.
    let pivot = Vec3::new(0.0, 0.2, 0.1);
    let case_pivot = t.table_to_case(pivot);
    t.rotate_about(Quat::from_rotation_y(1.1), pivot).unwrap();
    assert!(approx(t.case_to_table(case_pivot), pivot, 1e-6));
    assert!(t
        .rotate_about(Quat::from_xyzw(0.0, 0.0, 0.0, 0.1), pivot)
        .is_err());

    t.reset();
    assert_eq!(t.current(), start);
    assert_eq!(t.to_contract().translation, [0.0, 0.15, 0.0]);
}

#[test]
fn scaling_keeps_the_pivot_fixed_when_clamped() {
    // Scale 1 -> requested ×50 is clamped to 10, so the factor applied is 10, not 50. The
    // pivot must stay where it is with the factor actually applied.
    let mut t = ModelTransform::new(&identity(), ScaleLimits::DEFAULT).unwrap();
    t.translate(Vec3::new(0.02, 0.15, -0.01)).unwrap();
    let pivot = Vec3::new(0.1, 0.2, 0.05);
    let case_pivot = t.table_to_case(pivot);
    let out = t.scale_about(50.0, pivot).unwrap();
    assert!(out.clamped);
    assert_eq!(t.current().scale, 10.0);
    assert!(close(f64::from(out.applied_factor), 10.0, 1e-6));
    assert!(approx(t.case_to_table(case_pivot), pivot, 1e-6));
    // Same downwards: ×0.001 is clamped to 0.1.
    let case_pivot = t.table_to_case(pivot);
    let out = t.scale_about(0.001, pivot).unwrap();
    assert!(out.clamped);
    assert!(close(f64::from(t.current().scale), 0.1, 1e-7));
    assert!(approx(t.case_to_table(case_pivot), pivot, 1e-6));
}

#[test]
fn transforms_stay_within_the_contract_range() {
    // `common.vec3` allows ±1e6 m per component. A setter that would leave the range refuses
    // and changes nothing, so `to_pieces` never fails because of the transform.
    let player = CyclePlayer::new(1, 1000, 90).unwrap();
    let mut s = SceneState::with_parts(&identity(), ScaleLimits::DEFAULT, player).unwrap();
    let before = s.transform().current();
    let out_of_range = |r: Result<(), SceneError>| matches!(r, Err(SceneError::Contract(_)));

    assert!(out_of_range(
        s.transform_mut().translate(Vec3::new(2.0e6, 0.0, 0.0))
    ));
    // Half a turn about a pivot 1.5e6 m away takes the origin to 3e6 m.
    assert!(out_of_range(s.transform_mut().rotate_about(
        Quat::from_rotation_z(std::f32::consts::PI),
        Vec3::new(1.5e6, 0.0, 0.0)
    )));
    assert!(out_of_range(s.transform_mut().set(
        Similarity::new(Vec3::new(0.0, -1.5e6, 0.0), Quat::IDENTITY, 1.0).unwrap()
    )));
    assert!(out_of_range(s.transform_mut().compose(
        &Similarity::new(Vec3::new(0.0, 0.0, 1.0e7), Quat::IDENTITY, 1.0).unwrap()
    )));
    assert_eq!(
        s.transform().current(),
        before,
        "refused changes leave it as it was"
    );

    // Inside the range is fine, and scaling about a far pivot that would leave it refuses.
    s.transform_mut()
        .translate(Vec3::new(5.0e5, 0.0, 0.0))
        .unwrap();
    let before = s.transform().current();
    assert!(matches!(
        s.transform_mut().scale_about(4.0, Vec3::ZERO),
        Err(SceneError::Contract(_))
    ));
    assert_eq!(s.transform().current(), before);
    s.to_pieces().unwrap();

    // A default outside the contract is refused at construction.
    let far = Transform {
        translation: [0.0, 0.0, 2.0e6],
        ..identity()
    };
    assert!(ModelTransform::new(&far, ScaleLimits::DEFAULT).is_err());
}

#[test]
fn clip_plane_stays_within_the_contract_range() {
    let player = CyclePlayer::new(1, 1000, 90).unwrap();
    let mut s = SceneState::with_parts(&identity(), ScaleLimits::DEFAULT, player).unwrap();
    s.set_clip_plane_case(Vec3::ZERO, Vec3::Y).unwrap();
    let kept = *s.clip_plane().unwrap();
    assert!(matches!(
        s.set_clip_plane_case(Vec3::new(3.0e6, 0.0, 0.0), Vec3::X),
        Err(SceneError::Contract(_))
    ));
    // At scale 0.1 a table point at 2e5 m is 2e6 m away in the case frame.
    s.transform_mut().scale_about(0.1, Vec3::ZERO).unwrap();
    assert!(matches!(
        s.set_clip_plane_table(Vec3::new(2.0e5, 0.0, 0.0), Vec3::X),
        Err(SceneError::Contract(_))
    ));
    assert_eq!(*s.clip_plane().unwrap(), kept, "the previous plane is kept");
    assert!(s.to_pieces().unwrap().clip_plane.is_some());
}

#[test]
fn clip_plane_from_the_table_with_a_rotated_and_scaled_model() {
    // Model: 90 degrees about +y, scale 2, translation (0, 0.15, 0). The case x axis points
    // to table -z, so a table plane through case_to_table((0.01,0,0)) = (0, 0.15, -0.02) with
    // table normal (0, 0, -1) is, in the case frame, the plane x = 0.01 with normal +x.
    let player = CyclePlayer::new(1, 1000, 90).unwrap();
    let mut s = SceneState::with_parts(&identity(), ScaleLimits::DEFAULT, player).unwrap();
    s.transform_mut()
        .set(
            Similarity::new(
                Vec3::new(0.0, 0.15, 0.0),
                Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
                2.0,
            )
            .unwrap(),
        )
        .unwrap();
    let table_point = Vec3::new(0.0, 0.15, -0.02);
    let table_normal = Vec3::new(0.0, 0.0, -1.0);
    s.set_clip_plane_table(table_point, table_normal).unwrap();
    let plane = s.clip_plane().unwrap().plane;
    assert!(approx(plane.point(), Vec3::new(0.01, 0.0, 0.0), 1e-7));
    assert!(approx(plane.normal(), Vec3::X, 1e-6), "{}", plane.normal());
    assert!(s.clip_hides(Vec3::new(0.0, 0.0, 0.0)));
    assert!(!s.clip_hides(Vec3::new(0.02, 0.0, 0.0)));
    // The side hidden in the case frame is the side hidden in the table frame.
    for p in [
        Vec3::new(0.003, -0.02, 0.01),
        Vec3::new(0.015, 0.01, -0.03),
        Vec3::new(-0.04, 0.02, 0.02),
        Vec3::new(0.05, -0.01, 0.0),
    ] {
        let in_table = (s.transform().case_to_table(p) - table_point).dot(table_normal) < 0.0;
        assert_eq!(s.clip_hides(p), in_table, "{p}");
    }
}

// ---- measurements ------------------------------------------------------------------------------

#[test]
fn distances_by_hand() {
    // 3-4-5 triangle scaled to millimetres: 0.003 m and 0.004 m legs -> 5 mm.
    assert!(close(
        point_distance_mm(Vec3::ZERO, Vec3::new(0.003, 0.004, 0.0)),
        5.0,
        1e-6
    ));
    // Polyline (0,0,0) -> (0.01,0,0) -> (0.01,0.02,0) -> (0.01,0.02,0.02): 10 + 20 + 20 = 50 mm.
    let pts = [
        Vec3::ZERO,
        Vec3::new(0.01, 0.0, 0.0),
        Vec3::new(0.01, 0.02, 0.0),
        Vec3::new(0.01, 0.02, 0.02),
    ];
    assert!(close(polyline_length_mm(&pts).unwrap(), 50.0, 1e-5));
    assert!(polyline_length_mm(&pts[..1]).is_err());
    assert!(polyline_length_mm(&[Vec3::ZERO, Vec3::NAN]).is_err());
}

#[test]
fn measurements_are_contract_values() {
    let case = case();
    let mut s = SceneState::new(&case, ScaleLimits::DEFAULT, 90).unwrap();
    let id = s
        .add_distance(
            Vec3::ZERO,
            Vec3::new(0.0, 0.0, 0.012),
            &ctx(),
            Some("septum".into()),
            None,
        )
        .unwrap();
    assert_eq!(id, 1);
    let m = s.measurement(id).unwrap();
    assert_eq!(
        (m.kind, m.unit),
        (MeasurementKind::Distance, MeasurementUnit::Mm)
    );
    assert!(close(m.value, 12.0, 1e-5));
    m.validate().unwrap();

    // Distance to the solid sphere conduction_zone (centre (0.03,0,0), r 4 mm) from
    // (0.04,0,0): 10 - 4 = 6 mm, closest point (0.034,0,0).
    let id = s
        .add_distance_to_landmark(
            case.landmarks(),
            "conduction_zone",
            Vec3::new(0.04, 0.0, 0.0),
            &ctx(),
            None,
            None,
        )
        .unwrap();
    let m = s.measurement(id).unwrap();
    assert_eq!(m.kind, MeasurementKind::DistanceToLandmark);
    assert_eq!(
        m.landmark_id.as_ref().map(Slug::as_str),
        Some("conduction_zone")
    );
    assert!(close(m.value, 6.0, 1e-4), "{}", m.value);
    assert!(approx(
        Vec3::from_array(m.points[1]),
        Vec3::new(0.034, 0.0, 0.0),
        1e-7
    ));
    assert!(s
        .add_distance_to_landmark(case.landmarks(), "nope", Vec3::ZERO, &ctx(), None, None)
        .is_err());

    // Wall thickness: the value is the length of the segment across the wall (10 mm here).
    let id = s
        .add_wall_thickness(Vec3::ZERO, Vec3::new(0.0, 0.0, 0.01), &ctx(), None, None)
        .unwrap();
    let m = s.measurement(id).unwrap();
    assert_eq!(m.kind, MeasurementKind::WallThickness);
    assert!(close(m.value, 10.0, 1e-5), "{}", m.value);
    assert_eq!(m.points, vec![[0.0; 3], [0.0, 0.0, 0.01]]);
    let id = s.add_volume(1234.5, &ctx(), None, None).unwrap();
    let v = s.measurement(id).unwrap();
    assert_eq!((v.unit, v.points.len()), (MeasurementUnit::Mm3, 0));
    assert!(s.add_volume(-1.0, &ctx(), None, None).is_err());
    assert!(s
        .add_distance(Vec3::NAN, Vec3::ZERO, &ctx(), None, None)
        .is_err());

    assert_eq!(s.mark_stale_before_topology(1), 4);
    assert!(s.measurements().iter().all(|m| m.stale));
    s.remove_measurement(1).unwrap();
    assert!(matches!(
        s.remove_measurement(1),
        Err(SceneError::UnknownMeasurement(1))
    ));
    let next = s
        .add_distance(Vec3::ZERO, Vec3::X * 0.001, &ctx(), None, None)
        .unwrap();
    assert_eq!(next, 5, "identifiers are never reused");
}

#[test]
fn wall_thickness_matches_the_contract_example() {
    // contracts/examples/valid/common/measurement.wall_thickness.json: the points
    // (0.012, 0.004, -0.021) and (0.027, 0.006, -0.020) are sqrt(15² + 2² + 1²) =
    // sqrt(230) = 15.1658 mm apart, and the example's value is 15.166.
    let example: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(common::CONTRACTS_DIR)
                .join("examples/valid/common/measurement.wall_thickness.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let point = |i: usize| {
        let p: Vec<f32> = serde_json::from_value(example["points"][i].clone()).unwrap();
        Vec3::new(p[0], p[1], p[2])
    };
    let player = CyclePlayer::new(1, 1000, 90).unwrap();
    let mut s = SceneState::with_parts(&identity(), ScaleLimits::DEFAULT, player).unwrap();
    let id = s
        .add_wall_thickness(point(0), point(1), &ctx(), None, None)
        .unwrap();
    let value = s.measurement(id).unwrap().value;
    assert!(close(value, 230f64.sqrt(), 1e-4), "{value}");
    assert!(close(value, example["value"].as_f64().unwrap(), 1e-3));
    assert!(s
        .add_wall_thickness(Vec3::ZERO, Vec3::NAN, &ctx(), None, None)
        .is_err());
}

#[test]
fn measurement_and_annotation_limits() {
    let player = CyclePlayer::new(1, 1000, 90).unwrap();
    let mut s = SceneState::with_parts(&identity(), ScaleLimits::DEFAULT, player).unwrap();
    for _ in 0..256 {
        s.add_distance(Vec3::ZERO, Vec3::X * 0.001, &ctx(), None, None)
            .unwrap();
    }
    assert!(matches!(
        s.add_distance(Vec3::ZERO, Vec3::X, &ctx(), None, None),
        Err(SceneError::TooManyMeasurements)
    ));
    for _ in 0..256 {
        s.add_annotation(
            AnnotationKind::Marker,
            "m".into(),
            None,
            Vec3::ZERO,
            &[],
            &ctx(),
        )
        .unwrap();
    }
    assert!(matches!(
        s.add_annotation(
            AnnotationKind::Marker,
            "m".into(),
            None,
            Vec3::ZERO,
            &[],
            &ctx()
        ),
        Err(SceneError::TooManyAnnotations)
    ));
}

#[test]
fn annotations_stay_anchored_in_the_case_frame() {
    let case = case();
    let mut s = SceneState::new(&case, ScaleLimits::DEFAULT, 90).unwrap();
    let anchor = Vec3::new(0.01, 0.0, 0.0);
    let id = s
        .add_annotation(
            AnnotationKind::Finding,
            "Finding".into(),
            Some("text".into()),
            anchor,
            &[],
            &ctx(),
        )
        .unwrap();
    // Default transform: translation (0, 0.15, 0).
    assert!(approx(
        s.annotation_table_position(id).unwrap(),
        Vec3::new(0.01, 0.15, 0.0),
        1e-7
    ));
    s.transform_mut()
        .translate(Vec3::new(0.0, 0.0, 0.1))
        .unwrap();
    s.transform_mut()
        .scale_about(2.0, Vec3::new(0.0, 0.15, 0.1))
        .unwrap();
    // Moved with the model: (0, 0.15, 0.1) + 2 × (0.01, 0, 0).
    assert!(approx(
        s.annotation_table_position(id).unwrap(),
        Vec3::new(0.02, 0.15, 0.1),
        1e-7
    ));
    assert_eq!(
        s.annotation(id).unwrap().position,
        anchor.to_array(),
        "case frame unchanged"
    );

    // Region needs three points; others none.
    assert!(s
        .add_annotation(
            AnnotationKind::Region,
            "r".into(),
            None,
            anchor,
            &[Vec3::ZERO, Vec3::X],
            &ctx()
        )
        .is_err());
    assert!(s
        .add_annotation(
            AnnotationKind::Marker,
            "m".into(),
            None,
            anchor,
            &[Vec3::ZERO],
            &ctx()
        )
        .is_err());
    assert!(s
        .add_annotation(
            AnnotationKind::Marker,
            String::new(),
            None,
            anchor,
            &[],
            &ctx()
        )
        .is_err());
    s.set_annotation_visible(id, false, 11).unwrap();
    s.move_annotation(id, Vec3::ZERO, 12).unwrap();
    s.set_annotation_text(id, None, 13).unwrap();
    let a = s.annotation(id).unwrap();
    assert_eq!(
        (a.visible, a.position, a.tick, a.text.is_none()),
        (false, [0.0; 3], 13, true)
    );
    s.remove_annotation(id).unwrap();
    assert!(s.remove_annotation(id).is_err());
}

#[test]
fn clip_plane_is_kept_in_the_case_frame() {
    let case = case();
    let mut s = SceneState::new(&case, ScaleLimits::DEFAULT, 90).unwrap();
    // Table plane through (0, 0.15, 0) with normal +x: in the case frame (default transform,
    // translation only) it passes through the origin with normal +x.
    s.set_clip_plane_table(Vec3::new(0.0, 0.15, 0.0), Vec3::X)
        .unwrap();
    let plane = s.clip_plane().unwrap().plane.to_contract();
    assert!(approx(Vec3::from_array(plane.point), Vec3::ZERO, 1e-7));
    assert!(approx(Vec3::from_array(plane.normal), Vec3::X, 1e-7));
    assert!(s.clip_hides(Vec3::new(-0.01, 0.0, 0.0)));
    assert!(!s.clip_hides(Vec3::new(0.01, 0.0, 0.0)));
    assert!(s.set_clip_enabled(false));
    assert!(!s.clip_hides(Vec3::new(-0.01, 0.0, 0.0)));
    assert!(
        s.to_pieces().unwrap().clip_plane.is_none(),
        "disabled plane is not published"
    );
    s.set_clip_enabled(true);
    assert!(s.to_pieces().unwrap().clip_plane.is_some());
    assert!(s.set_clip_plane_case(Vec3::ZERO, Vec3::ZERO).is_err());
    s.clear_clip_plane();
    assert!(!s.set_clip_enabled(true));
}

// ---- mode and tool -----------------------------------------------------------------------------

#[test]
fn mode_and_tool_rules() {
    let case = case();
    let mut s = SceneState::new(&case, ScaleLimits::DEFAULT, 90).unwrap();
    assert_eq!(
        (s.mode(), s.tool(), s.tool_armed()),
        (Mode::Function, Tool::Navigate, false)
    );
    assert_eq!(
        s.set_tool(Tool::Resect, &case),
        Err(CommandRejectReason::InvalidInMode)
    );
    s.player_mut().seek_phase(1.5).unwrap();

    let change = s.set_mode(Mode::Rehearsal, &case).unwrap();
    assert!(change.changed);
    assert_eq!(s.player().phase(), 0.0, "rest phase");
    assert!(!s.player().is_playing());
    s.set_tool(Tool::Resect, &case).unwrap();
    assert_eq!(
        s.arm(DestructiveTool::Incise),
        Err(CommandRejectReason::ToolMismatch)
    );
    assert_eq!(s.arm(DestructiveTool::Resect), Ok(true));
    assert_eq!(s.arm(DestructiveTool::Resect), Ok(false));

    let change = s.set_mode(Mode::Function, &case).unwrap();
    assert!(change.disarmed && change.tool_reset);
    assert_eq!((s.tool(), s.tool_armed()), (Tool::Navigate, false));
    assert_eq!(
        s.arm(DestructiveTool::Resect),
        Err(CommandRejectReason::ToolNotDestructive)
    );

    // A view-only case has no simulation region and its template allows only four tools.
    let study = common::write_signed(
        &starkpel_scene::test_support::BundleBuilder::view_only_study(common::KEY_ID),
        starkpel_scene::test_support::TestSigner::generate(common::KEY_ID),
        "scene-study",
    )
    .load()
    .unwrap();
    let mut v = SceneState::new(&study, ScaleLimits::DEFAULT, 90).unwrap();
    assert_eq!(
        v.set_mode(Mode::Rehearsal, &study),
        Err(CommandRejectReason::NoSimRegion)
    );
    assert_eq!(
        v.set_tool(Tool::Retract, &study),
        Err(CommandRejectReason::ToolNotEnabled)
    );
    v.set_tool(Tool::Measure, &study).unwrap();
}

#[test]
fn retract_is_rehearsal_only_and_not_destructive() {
    let case = case();
    let mut s = SceneState::new(&case, ScaleLimits::DEFAULT, 90).unwrap();
    // The template enables retract, but only in rehearsal.
    for tool in [Tool::Retract, Tool::Incise] {
        assert_eq!(
            s.set_tool(tool, &case),
            Err(CommandRejectReason::InvalidInMode),
            "{tool:?}"
        );
    }
    for tool in [Tool::Navigate, Tool::Clip, Tool::Measure, Tool::Annotate] {
        s.check_tool(tool, &case).unwrap();
    }
    s.set_mode(Mode::Rehearsal, &case).unwrap();
    s.set_tool(Tool::Retract, &case).unwrap();
    assert_eq!(
        s.arm(DestructiveTool::Resect),
        Err(CommandRejectReason::ToolNotDestructive)
    );
    // Back to function: retract becomes navigate; nothing was armed.
    let change = s.set_mode(Mode::Function, &case).unwrap();
    assert_eq!(
        (change.changed, change.disarmed, change.tool_reset),
        (true, false, true)
    );
    assert_eq!(s.tool(), Tool::Navigate);

    // A non-destructive tool survives the change to function.
    s.set_mode(Mode::Rehearsal, &case).unwrap();
    s.set_tool(Tool::Measure, &case).unwrap();
    let change = s.set_mode(Mode::Function, &case).unwrap();
    assert!(!change.tool_reset);
    assert_eq!(s.tool(), Tool::Measure);
    // The same mode changes nothing.
    let change = s.set_mode(Mode::Function, &case).unwrap();
    assert!(!change.changed);
}

#[test]
fn reset_all_and_pieces() {
    let case = case();
    let mut s = SceneState::new(&case, ScaleLimits::DEFAULT, 90).unwrap();
    s.set_mode(Mode::Rehearsal, &case).unwrap();
    s.set_tool(Tool::Incise, &case).unwrap();
    s.arm(DestructiveTool::Incise).unwrap();
    s.transform_mut().translate(Vec3::X).unwrap();
    s.set_clip_plane_case(Vec3::ZERO, Vec3::Y).unwrap();
    s.add_distance(Vec3::ZERO, Vec3::X * 0.01, &ctx(), None, None)
        .unwrap();
    s.player_mut().set_speed(2.0).unwrap();

    assert!(s.reset_all());
    let p = s.to_pieces().unwrap();
    assert_eq!(
        (p.mode, p.tool, p.tool_armed),
        (Mode::Function, Tool::Navigate, false)
    );
    assert_eq!(p.model_transform.translation, [0.0, 0.15, 0.0]);
    assert!(p.clip_plane.is_none() && p.measurements.is_empty() && p.annotations.is_empty());
    assert_eq!(
        (p.playback.playing, p.playback.phase, p.playback.speed),
        (true, 0.0, 1.0)
    );
    assert_eq!(p.playback.phase_count, 3);
}

// ---- landmarks ---------------------------------------------------------------------------------

#[test]
fn landmark_distances_by_hand() {
    let case = case();
    let l = case.landmarks();

    // Closed polyline (diamond in y = 0.03 with vertices at ±0.01 on x and z). From its
    // centre (0, 0.03, 0) every edge is at 0.01/√2 m; the closest point of the first edge
    // is its midpoint (0.005, 0.03, 0.005).
    let d = l
        .distance_to("annulus_ref", &Probe::Point(Vec3::new(0.0, 0.03, 0.0)))
        .unwrap();
    assert!(
        close(d.distance_m, 0.01 / 2f64.sqrt(), TOL_M),
        "{}",
        d.distance_m
    );
    assert!(approx(
        d.closest_on_landmark,
        Vec3::new(0.005, 0.03, 0.005),
        1e-7
    ));
    // 1 cm above the centre: sqrt(0.01² + (0.01/√2)²) = sqrt(1.5e-4).
    let d = l
        .distance_to("annulus_ref", &Probe::Point(Vec3::new(0.0, 0.04, 0.0)))
        .unwrap();
    assert!(close(d.distance_m, 1.5e-4f64.sqrt(), TOL_M));
    // The closing edge (last -> first) counts: near (0.005, 0.03, -0.005).
    let d = l
        .distance_to("annulus_ref", &Probe::Point(Vec3::new(0.006, 0.03, -0.006)))
        .unwrap();
    assert!(
        close(d.distance_m, 0.002 / 2f64.sqrt(), TOL_M),
        "{}",
        d.distance_m
    );

    // Solid sphere: outside 6 mm, inside 0.
    let d = l
        .distance_to("conduction_zone", &Probe::Point(Vec3::new(0.04, 0.0, 0.0)))
        .unwrap();
    assert!(close(d.distance_m, 0.006, TOL_M));
    let inside = Vec3::new(0.031, 0.001, 0.0);
    let d = l
        .distance_to("conduction_zone", &Probe::Point(inside))
        .unwrap();
    assert_eq!(d.distance_m, 0.0);
    assert_eq!(d.closest_on_landmark, inside);

    // Point landmark (-0.01, -0.005, 0.015) from (-0.01, -0.005, 0): 15 mm.
    let d = l
        .distance_to("mitral_point", &Probe::Point(Vec3::new(-0.01, -0.005, 0.0)))
        .unwrap();
    assert!(close(d.distance_m, 0.015, TOL_M));

    // Sphere probe radius 2 mm at (0.04,0,0): 6 - 2 = 4 mm; its closest point (0.038,0,0).
    let d = l
        .distance_to(
            "conduction_zone",
            &Probe::Sphere {
                center: Vec3::new(0.04, 0.0, 0.0),
                radius: 0.002,
            },
        )
        .unwrap();
    assert!(close(d.distance_m, 0.004, TOL_M));
    assert!(approx(d.closest_on_probe, Vec3::new(0.038, 0.0, 0.0), 1e-7));
    // Capsule along y through x = 0.04, radius 1 mm: 6 - 1 = 5 mm.
    let capsule = Probe::Capsule {
        a: Vec3::new(0.04, -0.01, 0.0),
        b: Vec3::new(0.04, 0.01, 0.0),
        radius: 0.001,
    };
    let d = l.distance_to("conduction_zone", &capsule).unwrap();
    assert!(close(d.distance_m, 0.005, TOL_M));
    // A probe that overlaps reports 0.
    let d = l
        .distance_to(
            "mitral_point",
            &Probe::Sphere {
                center: Vec3::new(-0.01, -0.005, 0.014),
                radius: 0.002,
            },
        )
        .unwrap();
    assert_eq!(d.distance_m, 0.0);

    // Hostile probes are refused.
    assert!(l.distances(&Probe::Point(Vec3::NAN)).is_err());
    assert!(l
        .distances(&Probe::Sphere {
            center: Vec3::ZERO,
            radius: -1.0
        })
        .is_err());
    assert!(l
        .distances(&Probe::Capsule {
            a: Vec3::ZERO,
            b: Vec3::INFINITY,
            radius: 0.0
        })
        .is_err());
}

#[test]
fn landmarks_within_a_margin() {
    let case = case();
    let l = case.landmarks();
    let at = |x: f32| Probe::Point(Vec3::new(x, 0.0, 0.0));
    let ids = |v: Vec<starkpel_scene::LandmarkDistance>| -> Vec<String> {
        v.into_iter().map(|d| d.id.to_string()).collect()
    };
    // 6 mm from the sphere surface; the margin is inclusive.
    assert_eq!(
        ids(l.within(&at(0.04), Margin::Fixed(0.006)).unwrap()),
        ["conduction_zone"]
    );
    assert!(l
        .within(&at(0.04), Margin::Fixed(0.0059))
        .unwrap()
        .is_empty());
    // Its own margin is 3 mm: at 2 mm it is reported, at 6 mm not.
    assert_eq!(
        ids(l.within(&at(0.036), Margin::Uncertainty).unwrap()),
        ["conduction_zone"]
    );
    assert!(l.within(&at(0.04), Margin::Uncertainty).unwrap().is_empty());
    assert_eq!(
        ids(l.within(&at(0.04), Margin::UncertaintyPlus(0.003)).unwrap()),
        ["conduction_zone"]
    );
    assert!(l.within(&at(0.04), Margin::Fixed(-1.0)).is_err());
    assert!(l.within(&at(0.04), Margin::Fixed(f64::NAN)).is_err());

    let nearest = l.nearest(&at(0.04)).unwrap().unwrap();
    assert_eq!(nearest.id.as_str(), "conduction_zone");

    // Hard limit: containment only, the margin does not enlarge it.
    assert_eq!(l.hard_limits_hit(&[Vec3::new(0.033, 0.0, 0.0)]).len(), 1);
    assert!(
        l.hard_limits_hit(&[Vec3::new(0.0345, 0.0, 0.0)]).is_empty(),
        "inside the margin, outside the sphere"
    );
    assert!(l.hard_limits_hit(&[Vec3::NAN]).is_empty());
}

// ---- alternatives ------------------------------------------------------------------------------

#[test]
fn alternatives_save_restore_and_compare() {
    let case = case();
    let mut s = SceneState::new(&case, ScaleLimits::DEFAULT, 90).unwrap();
    let mut alts: Alternatives<Vec<u32>> = Alternatives::new();
    assert!(alts.compare().is_none());

    s.add_distance(Vec3::ZERO, Vec3::X * 0.01, &ctx(), None, None)
        .unwrap();
    let summary_a = AlternativeSummary {
        removed_volume_mm3: 100.0,
        min_residual_thickness_mm: Some(9.0),
        landmark_min_distances: vec![LandmarkMinDistance {
            landmark_id: Slug::new("conduction_zone").unwrap(),
            distance_mm: 5.0,
        }],
    };
    assert!(!alts
        .save(SnapshotSlot::A, 100, &s, Some(vec![1, 2]), summary_a)
        .unwrap());

    s.transform_mut().translate(Vec3::Y * 0.1).unwrap();
    s.add_distance(Vec3::ZERO, Vec3::Y * 0.01, &ctx(), None, None)
        .unwrap();
    let summary_b = AlternativeSummary {
        removed_volume_mm3: 160.0,
        min_residual_thickness_mm: None,
        landmark_min_distances: vec![
            LandmarkMinDistance {
                landmark_id: Slug::new("mitral_point").unwrap(),
                distance_mm: 7.0,
            },
            LandmarkMinDistance {
                landmark_id: Slug::new("conduction_zone").unwrap(),
                distance_mm: 3.5,
            },
        ],
    };
    alts.save(SnapshotSlot::B, 200, &s, Some(vec![3]), summary_b)
        .unwrap();

    let infos = alts.snapshot_infos().unwrap();
    assert_eq!(infos.len(), 2);
    assert_eq!(
        (infos[0].slot, infos[0].tick, infos[0].removed_volume_mm3),
        (SnapshotSlot::A, 100, 100.0)
    );

    let c = alts.compare().unwrap();
    assert_eq!(c.removed_volume_mm3.difference, Some(60.0));
    assert_eq!(c.min_residual_thickness_mm.a, Some(9.0));
    assert_eq!(
        c.min_residual_thickness_mm.difference, None,
        "not measured in B"
    );
    let names: Vec<&str> = c
        .landmark_min_distances
        .iter()
        .map(|(id, _)| id.as_str())
        .collect();
    assert_eq!(names, ["conduction_zone", "mitral_point"]);
    assert_eq!(c.landmark_min_distances[0].1.difference, Some(-1.5));
    assert_eq!(c.landmark_min_distances[1].1.a, None);

    // Restore A: its scene comes back, the tool is disarmed, the sim part is handed over.
    s.set_mode(Mode::Rehearsal, &case).unwrap();
    s.set_tool(Tool::Resect, &case).unwrap();
    s.arm(DestructiveTool::Resect).unwrap();
    let restored = alts.restore(SnapshotSlot::A, &mut s).unwrap().unwrap();
    assert_eq!(restored.sim, Some(vec![1, 2]));
    assert_eq!(s.measurements().len(), 1);
    assert_eq!(s.transform().to_contract().translation, [0.0, 0.15, 0.0]);
    assert!(!s.tool_armed());
    let next = s
        .add_distance(Vec3::ZERO, Vec3::Z * 0.01, &ctx(), None, None)
        .unwrap();
    assert_eq!(next, 3, "identifiers keep increasing after a restore");

    alts.clear();
    assert!(alts.restore(SnapshotSlot::B, &mut s).unwrap().is_none());
    let bad = AlternativeSummary {
        removed_volume_mm3: f64::NAN,
        ..Default::default()
    };
    assert!(alts.save(SnapshotSlot::A, 1, &s, None, bad).is_err());
    assert!(alts.get(SnapshotSlot::A).is_none());
}

#[test]
fn pieces_fill_a_scene_state() {
    let case = case();
    let mut s = SceneState::new(&case, ScaleLimits::DEFAULT, 90).unwrap();
    s.add_distance(Vec3::ZERO, Vec3::X * 0.01, &ctx(), None, None)
        .unwrap();
    s.add_annotation(
        AnnotationKind::Marker,
        "Entry".into(),
        None,
        Vec3::ZERO,
        &[],
        &ctx(),
    )
    .unwrap();
    s.set_clip_plane_case(Vec3::ZERO, Vec3::Z).unwrap();
    let pieces = s.to_pieces().unwrap();
    pieces.model_transform.validate().unwrap();
    pieces.playback.validate().unwrap();
    assert_eq!(pieces.measurements.len(), 1);
    assert_eq!(pieces.annotations.len(), 1);
    assert!(pieces.clip_plane.is_some());
    // A speed the contract cannot carry is reported, not hidden.
    s.player_mut().set_speed(0.0).unwrap();
    assert!(s.to_pieces().is_err());
}

#[test]
fn restore_refuses_snapshots_that_could_not_be_published() {
    let case = case();
    let mut s = SceneState::new(&case, ScaleLimits::DEFAULT, 90).unwrap();
    s.add_distance(Vec3::ZERO, Vec3::X * 0.01, &ctx(), None, None)
        .unwrap();
    s.add_distance(Vec3::ZERO, Vec3::Y * 0.01, &ctx(), None, None)
        .unwrap();
    let good = s.snapshot();
    let current = s.clone();

    let mut repeated = good.clone();
    repeated.measurements[1].id = repeated.measurements[0].id;
    assert_eq!(s.restore(&repeated), Err(SceneError::SnapshotIdentifiers));

    let mut too_many = good.clone();
    too_many.measurements = (1..=257)
        .map(|id| {
            let mut m = good.measurements[0].clone();
            m.id = id;
            m
        })
        .collect();
    assert_eq!(s.restore(&too_many), Err(SceneError::TooManyMeasurements));

    let mut bad_value = good.clone();
    bad_value.measurements[0].value = -1.0;
    assert!(matches!(
        s.restore(&bad_value),
        Err(SceneError::Contract(_))
    ));

    let mut far = good.clone();
    far.transform.translation = Vec3::new(0.0, 5.0e6, 0.0);
    assert!(matches!(s.restore(&far), Err(SceneError::Contract(_))));

    assert_eq!(s, current, "refused restores change nothing");
    s.restore(&good).unwrap();
    s.to_pieces().unwrap();
}
