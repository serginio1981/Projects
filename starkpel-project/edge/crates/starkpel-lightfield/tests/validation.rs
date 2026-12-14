//! Degenerate single-view rig and rejection of invalid parameters.

mod common;

use common::{base_params, ndc, Reference, CLIP_RANGES, DISTRIBUTIONS};
use glam::{Mat4, Quat, Vec3};
use starkpel_lightfield::{
    ClipDepthRange, RigError, RigPose, ViewRig, ViewRigParams, MAX_COORDINATE_M, MAX_VIEW_COUNT,
};

#[test]
fn single_view_is_a_plain_centred_camera() {
    for (spacing, placement) in DISTRIBUTIONS {
        let params = ViewRigParams {
            view_count: 1,
            spacing,
            placement,
            ..base_params()
        };
        let rig = ViewRig::new(params).expect("a single view is valid");
        assert_eq!(rig.view_count(), 1);
        for clip_depth in CLIP_RANGES {
            let views = rig.views(clip_depth);
            assert_eq!(views.len(), 1);
            let view = views[0];
            assert_eq!(view.index, 0);
            assert_eq!(view.offset_m, 0.0);
            assert_eq!(view.angle_rad, 0.0);
            assert!(view.view.is_finite() && view.projection.is_finite());
            // Symmetric frustum: no shear.
            assert_eq!(view.projection.z_axis.x, 0.0);
            assert_eq!(rig.view(0, clip_depth), Some(view));
            assert_eq!(rig.view(1, clip_depth), None);

            // It still frames the focal plane window.
            let reference = Reference::from_params(&params);
            let corner = reference.rig_point(reference.half_w, -reference.half_h, reference.d);
            let image = ndc(&view, corner);
            assert!((image.x - 1.0).abs() < 1e-5 && (image.y + 1.0).abs() < 1e-5);
        }
        // The whole cone belongs to the only view.
        let half = params.view_cone_rad / 2.0;
        assert_eq!(rig.observer_zone_edges_rad(), vec![-half, half]);
        for angle in [-half, -0.1, 0.0, 0.2, half] {
            assert_eq!(rig.view_for_observer_angle(angle), Some(0));
        }
        assert_eq!(rig.view_for_observer_angle(half * 1.01), None);
        assert_eq!(rig.view_for_observer_angle(-half * 1.01), None);
    }
}

#[test]
fn single_view_projection_equals_glam_perspective() {
    let params = ViewRigParams {
        view_count: 1,
        ..base_params()
    };
    let rig = ViewRig::new(params).expect("valid parameters");
    let view = rig.view(0, ClipDepthRange::ZeroToOne).expect("view 0");
    let reference = Mat4::perspective_rh(
        params.vertical_fov_rad,
        params.aspect_ratio,
        params.near_m,
        params.far_m,
    );
    for (got, expected) in view
        .projection
        .to_cols_array()
        .iter()
        .zip(reference.to_cols_array())
    {
        assert!((got - expected).abs() <= 8.0 * f32::EPSILON * expected.abs());
    }
}

/// Applies `edit` to valid parameters and returns the validation error.
fn rejected(edit: impl FnOnce(&mut ViewRigParams)) -> RigError {
    let mut params = base_params();
    edit(&mut params);
    ViewRig::new(params).expect_err("parameters must be rejected")
}

#[test]
fn view_count_out_of_range_is_rejected() {
    assert_eq!(
        rejected(|p| p.view_count = 0),
        RigError::ViewCountOutOfRange {
            got: 0,
            max: MAX_VIEW_COUNT
        }
    );
    assert_eq!(
        rejected(|p| p.view_count = MAX_VIEW_COUNT + 1),
        RigError::ViewCountOutOfRange {
            got: MAX_VIEW_COUNT + 1,
            max: MAX_VIEW_COUNT
        }
    );
    let mut params = base_params();
    params.view_count = MAX_VIEW_COUNT;
    let rig = ViewRig::new(params).expect("the maximum is accepted");
    assert_eq!(
        rig.views(ClipDepthRange::ZeroToOne).len(),
        MAX_VIEW_COUNT as usize
    );
}

#[test]
fn angles_out_of_range_are_rejected() {
    for bad in [0.0, -0.3, std::f32::consts::PI, 3.5, 7.0] {
        assert_eq!(
            rejected(|p| p.view_cone_rad = bad),
            RigError::ViewConeOutOfRange { got: bad }
        );
        assert_eq!(
            rejected(|p| p.vertical_fov_rad = bad),
            RigError::VerticalFovOutOfRange { got: bad }
        );
    }
    // Just inside the open interval is accepted: the largest f32 below pi and
    // a small positive angle.
    let mut params = base_params();
    params.view_cone_rad = f32::from_bits(std::f32::consts::PI.to_bits() - 1);
    params.vertical_fov_rad = 1.0e-3;
    assert!(ViewRig::new(params).is_ok());
}

#[test]
fn non_positive_lengths_and_ratios_are_rejected() {
    for bad in [0.0, -1.0] {
        assert_eq!(
            rejected(|p| p.aspect_ratio = bad),
            RigError::AspectRatioNotPositive { got: bad }
        );
        assert_eq!(
            rejected(|p| p.focal_distance_m = bad),
            RigError::FocalDistanceNotPositive { got: bad }
        );
        assert_eq!(
            rejected(|p| p.near_m = bad),
            RigError::NearNotPositive { got: bad }
        );
    }
}

#[test]
fn near_must_be_closer_than_far() {
    let base = base_params();
    assert_eq!(
        rejected(|p| p.far_m = p.near_m),
        RigError::NearNotLessThanFar {
            near_m: base.near_m,
            far_m: base.near_m
        }
    );
    assert_eq!(
        rejected(|p| {
            p.near_m = 2.0;
            p.far_m = 1.0;
        }),
        RigError::NearNotLessThanFar {
            near_m: 2.0,
            far_m: 1.0
        }
    );
}

#[test]
fn focal_plane_must_be_inside_the_depth_range() {
    let base = base_params();
    assert_eq!(
        rejected(|p| p.near_m = p.focal_distance_m * 1.5),
        RigError::FocalPlaneOutsideDepthRange {
            focal_distance_m: base.focal_distance_m,
            near_m: base.focal_distance_m * 1.5,
            far_m: base.far_m
        }
    );
    assert_eq!(
        rejected(|p| p.far_m = p.focal_distance_m * 0.9),
        RigError::FocalPlaneOutsideDepthRange {
            focal_distance_m: base.focal_distance_m,
            near_m: base.near_m,
            far_m: base.focal_distance_m * 0.9
        }
    );
    // The focal plane may coincide with either clipping plane.
    let mut params = base;
    params.near_m = params.focal_distance_m;
    assert!(ViewRig::new(params).is_ok());
    let mut params = base;
    params.far_m = params.focal_distance_m;
    assert!(ViewRig::new(params).is_ok());
}

#[test]
fn non_finite_values_are_rejected() {
    type Setter = fn(&mut ViewRigParams, f32);
    let scalar_fields: [(&str, Setter); 6] = [
        ("view_cone_rad", |p, v| p.view_cone_rad = v),
        ("focal_distance_m", |p, v| p.focal_distance_m = v),
        ("vertical_fov_rad", |p, v| p.vertical_fov_rad = v),
        ("aspect_ratio", |p, v| p.aspect_ratio = v),
        ("near_m", |p, v| p.near_m = v),
        ("far_m", |p, v| p.far_m = v),
    ];
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for (name, set) in scalar_fields {
            assert_eq!(rejected(|p| set(p, bad)), RigError::NonFinite { name });
        }
        assert_eq!(
            rejected(|p| p.center_pose.position.y = bad),
            RigError::NonFinite {
                name: "center_pose.position"
            }
        );
        assert_eq!(
            rejected(|p| p.center_pose.orientation = Quat::from_xyzw(0.0, bad, 0.0, 1.0)),
            RigError::NonFinite {
                name: "center_pose.orientation"
            }
        );
    }
}

#[test]
fn zero_quaternion_is_rejected_and_scaled_quaternions_are_normalised() {
    assert_eq!(
        rejected(|p| p.center_pose.orientation = Quat::from_xyzw(0.0, 0.0, 0.0, 0.0)),
        RigError::ZeroOrientation
    );
    // Any non-zero multiple of a quaternion encodes the same rotation.
    let base = base_params();
    let q = base.center_pose.orientation;
    let reference = ViewRig::new(base)
        .expect("valid parameters")
        .views(ClipDepthRange::ZeroToOne);
    for scale in [1.0e-20_f32, 0.5, 250.0, -1.0] {
        let mut params = base;
        params.center_pose.orientation =
            Quat::from_xyzw(q.x * scale, q.y * scale, q.z * scale, q.w * scale);
        let views = ViewRig::new(params)
            .expect("valid parameters")
            .views(ClipDepthRange::ZeroToOne);
        for (scaled, unit) in views.iter().zip(&reference) {
            let (a, b) = (scaled.view.to_cols_array(), unit.view.to_cols_array());
            for i in 0..16 {
                // The scaled components carry their own f32 rounding.
                assert!((a[i] - b[i]).abs() <= 8.0 * f32::EPSILON * (1.0 + b[i].abs()));
            }
            assert_eq!(scaled.projection, unit.projection);
        }
    }
}

#[test]
fn outputs_that_do_not_fit_in_f32_are_rejected() {
    // Individually valid inputs whose projection scale overflows
    // (1 / (aspect * tan(fov / 2)) is about 2e41)...
    assert_eq!(
        rejected(|p| {
            p.aspect_ratio = 1.0e-38;
            p.vertical_fov_rad = 1.0e-3;
        }),
        RigError::NotRepresentable {
            quantity: "projection matrix"
        }
    );
    // ...or collapses to zero (about 2.5e-46, below the smallest f32)...
    assert_eq!(
        rejected(|p| {
            p.aspect_ratio = 3.0e38;
            p.vertical_fov_rad = f32::from_bits(std::f32::consts::PI.to_bits() - 1);
        }),
        RigError::NotRepresentable {
            quantity: "projection scale"
        }
    );
    // ...or whose depth offset overflows (far * near / (far - near) is 6e38)...
    assert_eq!(
        rejected(|p| {
            p.near_m = 2.0e38;
            p.focal_distance_m = 2.5e38;
            p.far_m = 3.0e38;
            p.center_pose = RigPose::IDENTITY;
        }),
        RigError::NotRepresentable {
            quantity: "projection matrix"
        }
    );
    // ...or whose outermost eye is too far away (about 1e35 * 1.3e7 metres).
    assert_eq!(
        rejected(|p| {
            p.focal_distance_m = 1.0e35;
            p.near_m = 1.0e34;
            p.far_m = 2.0e35;
            p.view_cone_rad = f32::from_bits(std::f32::consts::PI.to_bits() - 1);
        }),
        RigError::NotRepresentable {
            quantity: "view offset"
        }
    );
    // ...or whose focal plane window is too wide to be reported
    // (aspect * d * tan(fov / 2) is about 6e39 metres)...
    assert_eq!(
        rejected(|p| {
            p.aspect_ratio = 3.0e38;
            p.focal_distance_m = 100.0;
            p.far_m = 1000.0;
        }),
        RigError::NotRepresentable {
            quantity: "focal plane window"
        }
    );
    // ...or collapses to a point (d * tan(fov / 2) is about 5e-47 metres).
    assert_eq!(
        rejected(|p| {
            p.focal_distance_m = 1.0e-40;
            p.near_m = 1.0e-41;
            p.vertical_fov_rad = 1.0e-6;
            p.center_pose = RigPose::IDENTITY;
        }),
        RigError::NotRepresentable {
            quantity: "focal plane window"
        }
    );
    // A huge far/near ratio alone is representable (it only costs depth
    // resolution), so it is accepted.
    let mut params = base_params();
    params.near_m = 1.0e-3;
    params.far_m = 3.0e38;
    let rig = ViewRig::new(params).expect("representable");
    for clip_depth in CLIP_RANGES {
        for view in rig.views(clip_depth) {
            assert!(view.view.is_finite() && view.projection.is_finite());
        }
    }
}

#[test]
fn look_at_builds_a_right_handed_basis_and_rejects_degenerate_input() {
    let eye = Vec3::new(0.2, 0.5, 0.8);
    let target = Vec3::new(0.0, 0.1, 0.0);
    let pose = RigPose::look_at(eye, target, Vec3::Y).expect("valid look_at");
    assert_eq!(pose.position, eye);
    let forward = (target - eye).normalize();
    // The rig looks along its local -Z, keeps +Y as close to the hint as
    // possible and has no roll about the viewing direction.
    assert!((pose.orientation * Vec3::NEG_Z - forward).length() < 1e-6);
    assert!((pose.orientation * Vec3::Y).dot(Vec3::Y) > 0.0);
    assert!((pose.orientation * Vec3::X).dot(Vec3::Y).abs() < 1e-6);
    // Right-handed: X x Y = Z.
    let (x, y, z) = (
        pose.orientation * Vec3::X,
        pose.orientation * Vec3::Y,
        pose.orientation * Vec3::Z,
    );
    assert!((x.cross(y) - z).length() < 1e-6);

    // Looking along world -Z with +Y up is the identity rotation, without
    // negative zeros in the quaternion.
    let axis_aligned =
        RigPose::look_at(Vec3::new(0.0, 0.0, 1.0), Vec3::ZERO, Vec3::Y).expect("valid look_at");
    assert_eq!(axis_aligned.orientation, Quat::IDENTITY);
    for component in axis_aligned.orientation.to_array() {
        assert!(component != 0.0 || component.is_sign_positive());
    }

    assert_eq!(
        RigPose::look_at(eye, eye, Vec3::Y),
        Err(RigError::LookAtCoincidentPoints)
    );
    assert_eq!(
        RigPose::look_at(eye, target, Vec3::ZERO),
        Err(RigError::LookAtDegenerateUp)
    );
    assert_eq!(
        RigPose::look_at(eye, target, target - eye),
        Err(RigError::LookAtDegenerateUp)
    );
    assert_eq!(
        RigPose::look_at(Vec3::new(f32::NAN, 0.0, 0.0), target, Vec3::Y),
        Err(RigError::NonFinite { name: "position" })
    );
    assert_eq!(
        RigPose::look_at(eye, Vec3::splat(f32::INFINITY), Vec3::Y),
        Err(RigError::NonFinite { name: "target" })
    );
    assert_eq!(
        RigPose::look_at(eye, target, Vec3::new(0.0, f32::NAN, 0.0)),
        Err(RigError::NonFinite { name: "up_hint" })
    );
}

#[test]
fn identity_pose_looks_down_negative_z() {
    let params = ViewRigParams {
        view_count: 3,
        center_pose: RigPose::IDENTITY,
        ..base_params()
    };
    let rig = ViewRig::new(params).expect("valid parameters");
    let views = rig.views(ClipDepthRange::NegativeOneToOne);
    assert_eq!(views[1].view, Mat4::IDENTITY);
    let expected = Vec3::new(0.0, 0.0, -params.focal_distance_m);
    assert_eq!(rig.focal_plane_center(), expected);
    // Translating the eye to +x moves the world to -x in eye space.
    assert_eq!(views[2].view.w_axis.x, -views[2].offset_m);
    assert_eq!(views[0].view.w_axis.x, -views[0].offset_m);
    // No negative zeros leak into the outputs.
    for view in &views {
        for entry in view
            .view
            .to_cols_array()
            .iter()
            .chain(&view.projection.to_cols_array())
        {
            assert!(*entry != 0.0 || entry.is_sign_positive());
        }
        assert!(view.offset_m != 0.0 || view.offset_m.is_sign_positive());
        assert!(view.angle_rad != 0.0 || view.angle_rad.is_sign_positive());
    }
    for component in rig.focal_plane_center().to_array() {
        assert!(component != 0.0 || component.is_sign_positive());
    }
    for edge in rig.observer_zone_edges_rad() {
        assert!(edge != 0.0 || edge.is_sign_positive());
    }
}

#[test]
fn cones_too_narrow_to_tell_the_views_apart_are_rejected() {
    // An odd subnormal cannot be halved exactly: the observer zone edges
    // would not be -cone / 2 and +cone / 2 (the smallest one would give the
    // edges -0.0 and 0.0).
    for bits in [1, 3, 5] {
        assert_eq!(
            rejected(|p| p.view_cone_rad = f32::from_bits(bits)),
            RigError::NotRepresentable {
                quantity: "view cone half angle"
            }
        );
    }
    // Eyes whose offsets coincide once rounded to f32: with the rig one
    // metre from the focal plane and a cone of two subnormal steps, the two
    // inner eyes of four would both be at offset zero.
    assert_eq!(
        rejected(|p| {
            p.view_count = 4;
            p.view_cone_rad = f32::from_bits(2);
            p.focal_distance_m = 1.0;
            p.center_pose = RigPose::IDENTITY;
        }),
        RigError::NotRepresentable {
            quantity: "view offset"
        }
    );
    assert_eq!(
        rejected(|p| {
            p.view_count = MAX_VIEW_COUNT;
            p.view_cone_rad = 1.0e-3;
            p.focal_distance_m = 1.0e-40;
            p.near_m = 1.0e-41;
            p.center_pose = RigPose::IDENTITY;
        }),
        RigError::NotRepresentable {
            quantity: "view offset"
        }
    );
    // A single view has nothing to tell apart; narrow but ordinary cones and
    // an even subnormal cone with two views are fine, and their outputs keep
    // the documented invariants.
    for (view_count, view_cone_rad) in [
        (1, f32::from_bits(2)),
        (2, f32::from_bits(2)),
        (2, 1.0e-30),
        (MAX_VIEW_COUNT, 1.0e-6),
    ] {
        let mut params = base_params();
        params.view_count = view_count;
        params.view_cone_rad = view_cone_rad;
        let rig = ViewRig::new(params).expect("representable");
        let views = rig.views(ClipDepthRange::ZeroToOne);
        assert!(views
            .windows(2)
            .all(|pair| pair[0].offset_m < pair[1].offset_m));
        let edges = rig.observer_zone_edges_rad();
        assert_eq!(edges[0], -view_cone_rad / 2.0);
        assert_eq!(edges[view_count as usize], view_cone_rad / 2.0);
        assert!(edges.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(edges
            .iter()
            .all(|edge| *edge != 0.0 || edge.is_sign_positive()));
    }
}

#[test]
fn positions_outside_the_coordinate_bound_are_rejected() {
    // The bound is the one of the contract's vec3 (see tests/contract.rs for
    // the comparison with the schema).
    assert_eq!(MAX_COORDINATE_M, 1.0e6);
    let outside = f32::from_bits(MAX_COORDINATE_M.to_bits() + 1);
    assert_eq!(
        rejected(|p| p.center_pose.position.y = -outside),
        RigError::PositionOutOfRange {
            limit_m: MAX_COORDINATE_M
        }
    );
    assert_eq!(
        rejected(|p| p.center_pose.position.x = f32::MAX),
        RigError::PositionOutOfRange {
            limit_m: MAX_COORDINATE_M
        }
    );
    // Rig inside, focal plane centre outside.
    assert_eq!(
        rejected(|p| {
            p.center_pose = RigPose::IDENTITY;
            p.focal_distance_m = 2.0e6;
            p.far_m = 4.0e6;
        }),
        RigError::FocalPlaneCenterOutOfRange {
            limit_m: MAX_COORDINATE_M
        }
    );
    // On the bound is accepted.
    let mut params = base_params();
    params.center_pose = RigPose {
        position: Vec3::new(
            MAX_COORDINATE_M,
            0.0,
            -MAX_COORDINATE_M + params.focal_distance_m,
        ),
        orientation: Quat::IDENTITY,
    };
    let rig = ViewRig::new(params).expect("on the bound");
    assert_eq!(rig.focal_plane_center().x, MAX_COORDINATE_M);
    assert_eq!(rig.focal_plane_center().z, -MAX_COORDINATE_M);
}
