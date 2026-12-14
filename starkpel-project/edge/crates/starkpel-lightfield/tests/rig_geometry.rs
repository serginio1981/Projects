//! Geometric correctness of the off-axis rig.
//!
//! Every expected value is built from the parameters in `f64` (see
//! `common::Reference`) or with `glam`'s own conventional constructors; none
//! reuses the matrices under test. Tolerances are the rounding bounds derived
//! in `common`.

mod common;

use common::{
    assert_close, base_params, clip, exact_ndc_depth, expected_offsets, eye_bound, ndc, ndc_bound,
    rolled_params, view_projection, Reference, CLIP_RANGES, DISTRIBUTIONS, SAFETY, U,
};
use glam::{DMat4, DVec3, DVec4, Mat4, Quat, Vec3};
use starkpel_lightfield::{
    ClipDepthRange, RigPose, ViewPlacement, ViewRig, ViewRigParams, ViewSpacing,
};

/// The base configurations crossed with the four view distributions.
fn configurations() -> Vec<ViewRigParams> {
    let mut all = Vec::new();
    for base in [base_params(), rolled_params()] {
        for (spacing, placement) in DISTRIBUTIONS {
            for view_count in [2, 9, 16] {
                all.push(ViewRigParams {
                    view_count,
                    spacing,
                    placement,
                    ..base
                });
            }
        }
    }
    all
}

/// Window-relative sample positions: inside, on the edge and outside.
const SAMPLES: [f64; 7] = [-2.0, -1.0, -0.4, 0.0, 0.3, 1.0, 1.7];

#[test]
fn focal_plane_points_project_identically_in_every_view() {
    for params in configurations() {
        let rig = ViewRig::new(params).expect("valid parameters");
        let reference = Reference::from_params(&params);
        let offsets = expected_offsets(&params);
        for clip_depth in CLIP_RANGES {
            let views = rig.views(clip_depth);
            for fx in SAMPLES {
                for fy in SAMPLES {
                    let world = reference.rig_point(
                        fx * reference.half_w,
                        fy * reference.half_h,
                        reference.d,
                    );
                    let expected_z = exact_ndc_depth(&reference, reference.d, clip_depth);
                    let first = ndc(&views[0], world);
                    let first_bound = ndc_bound(&reference, world, offsets[0], clip_depth);
                    for (view, &offset) in views.iter().zip(&offsets) {
                        let got = ndc(view, world);
                        let bound = ndc_bound(&reference, world, offset, clip_depth);
                        let what = format!("view {} at window ({fx}, {fy})", view.index);
                        // Against the exact value: the window maps onto [-1, 1]^2.
                        assert_close(got.x, fx, SAFETY * bound.x, &format!("{what}: ndc x"));
                        assert_close(got.y, fy, SAFETY * bound.y, &format!("{what}: ndc y"));
                        assert_close(got.z, expected_z, SAFETY * bound.z, &format!("{what}: z"));
                        // Against another view: no parallax on the focal plane.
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
                    }
                }
            }
        }
    }
}

#[test]
fn parallax_is_opposite_in_front_and_behind_and_monotonic_with_index() {
    for params in configurations() {
        let rig = ViewRig::new(params).expect("valid parameters");
        let reference = Reference::from_params(&params);
        let offsets = expected_offsets(&params);
        let views = rig.views(ClipDepthRange::NegativeOneToOne);
        // Depth factors relative to the focal distance: < 1 in front, > 1 behind.
        for depth_factor in [0.6, 0.85, 1.2, 2.0] {
            let depth = depth_factor * reference.d;
            assert!(depth > reference.near && depth < reference.far);
            for (fx, fy) in [(0.0, 0.0), (0.6, -0.5), (-0.9, 0.8)] {
                let world =
                    reference.rig_point(fx * reference.half_w, fy * reference.half_h, depth);
                let first_y = ndc(&views[0], world).y;
                for pair in views.windows(2) {
                    let (a, b) = (&pair[0], &pair[1]);
                    let (sa, sb) = (offsets[a.index as usize], offsets[b.index as usize]);
                    let (na, nb) = (ndc(a, world), ndc(b, world));
                    let bound_a =
                        ndc_bound(&reference, world, sa, ClipDepthRange::NegativeOneToOne);
                    let bound_b =
                        ndc_bound(&reference, world, sb, ClipDepthRange::NegativeOneToOne);
                    let tolerance = SAFETY * (bound_a.x + bound_b.x);
                    let step = nb.x - na.x;
                    let what = format!(
                        "views {}->{} at depth factor {depth_factor}, window ({fx}, {fy})",
                        a.index, b.index
                    );
                    // Sign: a point behind the focal plane follows the eye
                    // (towards +x as the index grows); a point in front moves
                    // against it.
                    if depth_factor > 1.0 {
                        assert!(step > tolerance, "{what}: step {step:e} is not positive");
                    } else {
                        assert!(step < -tolerance, "{what}: step {step:e} is not negative");
                    }
                    // Magnitude: disparity of a pinhole pair with baseline
                    // `sb - sa` imaged on the window.
                    let expected = (sb - sa) * (1.0 - reference.d / depth) / reference.half_w;
                    assert_close(step, expected, tolerance, &format!("{what}: disparity"));
                    // Horizontal parallax only.
                    assert_close(
                        nb.y,
                        first_y,
                        SAFETY * 2.0 * bound_b.y.max(bound_a.y),
                        &format!("{what}: ndc y"),
                    );
                }
            }
        }
    }
}

#[test]
fn every_view_is_a_pinhole_image_on_the_focal_plane_window() {
    // Independent model: intersect the ray eye -> point with the focal plane
    // and express the hit in window coordinates. An off-axis camera must
    // reproduce exactly that picture; a toed-in camera would not.
    for params in configurations() {
        let rig = ViewRig::new(params).expect("valid parameters");
        let reference = Reference::from_params(&params);
        let offsets = expected_offsets(&params);
        let views = rig.views(ClipDepthRange::ZeroToOne);
        for depth_factor in [0.5, 0.9, 1.0, 1.5, 3.0] {
            for (fx, fy) in [(0.0, 0.0), (1.3, 0.4), (-0.7, -1.1)] {
                let world = reference.rig_point(
                    fx * reference.half_w,
                    fy * reference.half_h,
                    depth_factor * reference.d,
                );
                for (view, &offset) in views.iter().zip(&offsets) {
                    let (wx, wy) = reference.window_coordinates(reference.eye(offset), world);
                    let got = ndc(view, world);
                    let bound = ndc_bound(&reference, world, offset, ClipDepthRange::ZeroToOne);
                    let what = format!("view {} depth factor {depth_factor}", view.index);
                    assert_close(got.x, wx, SAFETY * bound.x, &format!("{what}: ndc x"));
                    assert_close(got.y, wy, SAFETY * bound.y, &format!("{what}: ndc y"));
                }
            }
        }
    }
}

/// Entry-wise comparison against a reference evaluated in `f32`.
#[track_caller]
fn assert_matrix_close(actual: Mat4, expected: Mat4, relative: f32, absolute: f32, what: &str) {
    let (a, e) = (actual.to_cols_array(), expected.to_cols_array());
    for i in 0..16 {
        let tolerance = relative * e[i].abs() + absolute;
        assert!(
            (a[i] - e[i]).abs() <= tolerance,
            "{what}: entry {i} (column-major) is {} but the reference has {}",
            a[i],
            e[i]
        );
    }
}

#[test]
fn central_view_of_an_odd_count_is_a_conventional_symmetric_camera() {
    let eye = Vec3::new(0.15, 0.55, 0.70);
    let target = Vec3::new(-0.05, 0.10, 0.02);
    let up = Vec3::new(0.1, 1.0, -0.05);
    for (spacing, placement) in DISTRIBUTIONS {
        for view_count in [1, 3, 9, 45] {
            let params = ViewRigParams {
                view_count,
                spacing,
                placement,
                center_pose: RigPose::look_at(eye, target, up).expect("valid look_at"),
                ..base_params()
            };
            let rig = ViewRig::new(params).expect("valid parameters");
            let middle = view_count / 2;

            // References built by glam, in f32. A handful of roundings plus
            // one trigonometric call each; 8 epsilon covers them (assuming the
            // platform libm is accurate to about 1 ulp).
            let relative = 8.0 * f32::EPSILON;
            let gl = Mat4::perspective_rh_gl(
                params.vertical_fov_rad,
                params.aspect_ratio,
                params.near_m,
                params.far_m,
            );
            let zero_to_one = Mat4::perspective_rh(
                params.vertical_fov_rad,
                params.aspect_ratio,
                params.near_m,
                params.far_m,
            );
            let look_at = Mat4::look_at_rh(eye, target, up);

            let view_gl = rig
                .view(middle, ClipDepthRange::NegativeOneToOne)
                .expect("central view");
            let view_zo = rig
                .view(middle, ClipDepthRange::ZeroToOne)
                .expect("central view");
            assert_eq!(view_gl.offset_m, 0.0);
            assert_eq!(view_gl.angle_rad, 0.0);
            assert_matrix_close(view_gl.projection, gl, relative, 0.0, "projection [-1, 1]");
            assert_matrix_close(
                view_zo.projection,
                zero_to_one,
                relative,
                0.0,
                "projection [0, 1]",
            );
            // The shear entry is exactly zero and the matrix has the sparsity
            // of a symmetric perspective (absolute tolerance 0 above).
            assert_eq!(view_gl.projection.z_axis.x, 0.0);
            // Rotation entries are at most 1 and the translation is at most
            // |eye|; the reference normalises and crosses in f32.
            let absolute = 16.0 * f32::EPSILON * (1.0 + eye.length());
            assert_matrix_close(view_gl.view, look_at, 0.0, absolute, "view vs look_at_rh");
            assert_eq!(view_gl.view, view_zo.view);
        }
    }
}

#[test]
fn view_matrix_is_the_inverse_of_the_eye_pose() {
    // Pose given as an arbitrary unit quaternion: the view matrix of each eye
    // must invert "rotate, then translate to the eye position".
    let orientation = Quat::from_euler(glam::EulerRot::YXZ, 0.7, -0.4, 0.25);
    let position = Vec3::new(-0.4, 0.9, 0.3);
    let params = ViewRigParams {
        center_pose: RigPose {
            position,
            orientation,
        },
        ..base_params()
    };
    let rig = ViewRig::new(params).expect("valid parameters");
    let reference = Reference::from_params(&params);
    for (view, offset) in rig
        .views(ClipDepthRange::ZeroToOne)
        .iter()
        .zip(expected_offsets(&params))
    {
        let eye = reference.eye(offset).as_vec3();
        let expected = Mat4::from_rotation_translation(orientation, eye).inverse();
        let absolute = 16.0 * f32::EPSILON * (1.0 + eye.length());
        assert_matrix_close(view.view, expected, 0.0, absolute, "view vs inverse pose");
    }
}

#[test]
fn near_and_far_planes_map_to_the_bounds_of_the_depth_range() {
    for params in configurations() {
        let rig = ViewRig::new(params).expect("valid parameters");
        let reference = Reference::from_params(&params);
        let offsets = expected_offsets(&params);
        for (clip_depth, lower, upper) in [
            (ClipDepthRange::NegativeOneToOne, -1.0, 1.0),
            (ClipDepthRange::ZeroToOne, 0.0, 1.0),
        ] {
            for (view, &offset) in rig.views(clip_depth).iter().zip(&offsets) {
                for (fx, fy) in [(0.0, 0.0), (0.9, 0.9), (-1.5, 0.2), (0.3, -2.0)] {
                    let mut previous = f64::NEG_INFINITY;
                    for (depth, expected) in [
                        (reference.near, Some(lower)),
                        (reference.d, None),
                        (reference.far, Some(upper)),
                    ] {
                        let world = reference.rig_point(
                            fx * reference.half_w,
                            fy * reference.half_h,
                            depth,
                        );
                        let bound = ndc_bound(&reference, world, offset, clip_depth);
                        let clip_point = clip(view, world);
                        let z = clip_point.z / clip_point.w;
                        let what = format!(
                            "{clip_depth:?} view {} at ({fx}, {fy}), depth {depth}",
                            view.index
                        );
                        if let Some(expected) = expected {
                            assert_close(z, expected, SAFETY * bound.z, &what);
                        }
                        // w_clip is the eye-space depth, whatever x and y are.
                        assert_close(
                            clip_point.w,
                            depth,
                            SAFETY * eye_bound(&reference, world, offset),
                            &format!("{what}: w"),
                        );
                        // Depth grows with distance (the focal plane lies
                        // strictly between near and far in these parameters).
                        assert!(z > previous, "{what}: depth is not increasing");
                        previous = z;
                    }
                }
            }
        }
    }
}

#[test]
fn frustum_corners_on_the_focal_plane_coincide_between_views() {
    for params in configurations() {
        let rig = ViewRig::new(params).expect("valid parameters");
        let reference = Reference::from_params(&params);
        let offsets = expected_offsets(&params);
        for clip_depth in CLIP_RANGES {
            let views = rig.views(clip_depth);
            let mut corners_of_first: Vec<DVec3> = Vec::new();
            let mut tolerance_of_first = 0.0;
            for (view, &offset) in views.iter().zip(&offsets) {
                // Depth of the focal plane in this view's own NDC.
                let on_axis =
                    view.projection.as_dmat4() * DVec3::new(0.0, 0.0, -reference.d).extend(1.0);
                let focal_z = on_axis.z / on_axis.w;
                let inverse = view_projection(view).inverse();
                // Tolerance. `inverse` undoes the stored (f32-rounded)
                // matrices up to f64 noise, so the unprojected corner differs
                // from the exact one only through the relative rounding `U`
                // of the matrix entries (w, h: half window; s: offset; C: rig
                // centre; t: translation of the view matrix):
                // - eye space: the depth is exactly d (`focal_z` comes from
                //   the same stored projection), x is off by at most
                //   2 U (w + |s|) and y by at most U h;
                // - world space: undoing the stored rotation and translation
                //   moves the point by at most sqrt(3) U (|eye-space point|
                //   + |t|) + U |t|, with |eye-space point| <= d + w + h + |s|,
                //   |t| <= |C| + |s| and d <= |focal centre| + |C|.
                // The sum is below U (3.8 w + 2.8 h + 6.5 |s| + 4.5 |C|
                // + 1.8 |focal centre|), which is less than the tolerance
                // below once SAFETY = 4 is applied.
                let extent = reference.half_w + reference.half_h + 2.0 * offset.abs();
                let reach = reference.focal_center().length() + extent;
                let tolerance = SAFETY
                    * U
                    * (extent + 2.0 * (reach + reference.position.length() + offset.abs()));
                let mut corners = Vec::new();
                for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                    let world = inverse.project_point3(DVec3::new(sx, sy, focal_z));
                    let expected = reference.rig_point(
                        sx * reference.half_w,
                        sy * reference.half_h,
                        reference.d,
                    );
                    assert!(
                        (world - expected).length() <= tolerance,
                        "view {} corner ({sx}, {sy}): {world:?} vs {expected:?} (tolerance {tolerance:e})",
                        view.index
                    );
                    corners.push(world);
                }
                if corners_of_first.is_empty() {
                    corners_of_first = corners;
                    tolerance_of_first = tolerance;
                } else {
                    for (corner, first) in corners.iter().zip(&corners_of_first) {
                        assert!(
                            (*corner - *first).length() <= tolerance + tolerance_of_first,
                            "view {}: focal-plane corner differs from view 0",
                            view.index
                        );
                    }
                }
            }
            // The accessors describe the same window.
            let center = rig.focal_plane_center().as_dvec3();
            let half = rig.focal_plane_half_size_m();
            assert!(
                (center - reference.focal_center()).length() <= 4.0 * U * (1.0 + center.length())
            );
            assert_close(
                f64::from(half.x),
                reference.half_w,
                2.0 * U * reference.half_w,
                "half width",
            );
            assert_close(
                f64::from(half.y),
                reference.half_h,
                2.0 * U * reference.half_h,
                "half height",
            );
        }
    }
}

#[test]
fn views_are_translated_not_rotated() {
    for params in configurations() {
        let rig = ViewRig::new(params).expect("valid parameters");
        let reference = Reference::from_params(&params);
        let offsets = expected_offsets(&params);
        let views = rig.views(ClipDepthRange::NegativeOneToOne);
        let first = views[0].view;
        for (view, &offset) in views.iter().zip(&offsets) {
            // Bit-identical rotation in every view: parallel optical axes.
            assert_eq!(view.view.x_axis, first.x_axis);
            assert_eq!(view.view.y_axis, first.y_axis);
            assert_eq!(view.view.z_axis, first.z_axis);
            // Only the x translation changes.
            assert_eq!(view.view.w_axis.y, first.w_axis.y);
            assert_eq!(view.view.w_axis.z, first.w_axis.z);
            // The eye recovered from the matrix sits on the baseline.
            let eye = view.view.as_dmat4().inverse().transform_point3(DVec3::ZERO);
            let expected = reference.eye(offset);
            let tolerance = SAFETY * 2.0 * eye_bound(&reference, expected, offset);
            assert!(
                (eye - expected).length() <= tolerance,
                "view {}: eye {eye:?} is not on the baseline at {expected:?}",
                view.index
            );
        }
    }
}

#[test]
fn offsets_follow_the_documented_distribution() {
    for (spacing, placement) in DISTRIBUTIONS {
        for view_count in [1, 2, 3, 8, 45] {
            let params = ViewRigParams {
                view_count,
                spacing,
                placement,
                ..base_params()
            };
            let rig = ViewRig::new(params).expect("valid parameters");
            let views = rig.views(ClipDepthRange::ZeroToOne);
            let expected = expected_offsets(&params);
            let d = f64::from(params.focal_distance_m);
            let half_cone = f64::from(params.view_cone_rad) / 2.0;
            let n = view_count as usize;
            assert_eq!(views.len(), n);

            for (i, view) in views.iter().enumerate() {
                assert_eq!(view.index as usize, i);
                // Stored offset: the f64 value rounded once to f32.
                assert_close(
                    f64::from(view.offset_m),
                    expected[i],
                    1.01 * U * expected[i].abs() + 1e-12 * d,
                    "offset",
                );
                assert_close(
                    f64::from(view.angle_rad),
                    (expected[i] / d).atan(),
                    1.01 * U * half_cone + 1e-12,
                    "angle",
                );
                // Exactly antisymmetric about the rig centre.
                assert_eq!(view.offset_m, -views[n - 1 - i].offset_m);
            }
            // Strictly increasing: index 0 is the leftmost eye.
            for pair in views.windows(2) {
                assert!(pair[0].offset_m < pair[1].offset_m);
            }

            // Position of each eye in the quantity that is equally spaced.
            let coordinate = |offset: f64| match spacing {
                ViewSpacing::EqualAngle => (offset / d).atan(),
                ViewSpacing::EqualOffset => offset,
            };
            let cone_edge = match spacing {
                ViewSpacing::EqualAngle => half_cone,
                ViewSpacing::EqualOffset => d * half_cone.tan(),
            };
            let tolerance = 8.0 * U * cone_edge;
            if n >= 2 {
                let step = match placement {
                    ViewPlacement::EdgeAligned => 2.0 * cone_edge / (n as f64 - 1.0),
                    ViewPlacement::ZoneCentered => 2.0 * cone_edge / n as f64,
                };
                for pair in views.windows(2) {
                    let got = coordinate(f64::from(pair[1].offset_m))
                        - coordinate(f64::from(pair[0].offset_m));
                    assert_close(got, step, tolerance, "step between consecutive views");
                }
            }
            let outermost = coordinate(f64::from(views[n - 1].offset_m));
            let expected_outermost = match placement {
                ViewPlacement::EdgeAligned if n == 1 => 0.0,
                ViewPlacement::EdgeAligned => cone_edge,
                ViewPlacement::ZoneCentered => cone_edge * (1.0 - 1.0 / n as f64),
            };
            assert_close(outermost, expected_outermost, tolerance, "outermost view");
        }
    }
}

#[test]
fn axes_follow_the_documented_conventions() {
    let params = base_params();
    let rig = ViewRig::new(params).expect("valid parameters");
    let reference = Reference::from_params(&params);
    let views = rig.views(ClipDepthRange::NegativeOneToOne);
    let central = &views[views.len() / 2];
    let (w, h, d) = (reference.half_w, reference.half_h, reference.d);

    // +X of the rig is right on screen, +Y is up, and the camera looks at -Z.
    assert!(ndc(central, reference.rig_point(0.5 * w, 0.0, d)).x > 0.4);
    assert!(ndc(central, reference.rig_point(-0.5 * w, 0.0, d)).x < -0.4);
    assert!(ndc(central, reference.rig_point(0.0, 0.5 * h, d)).y > 0.4);
    assert!(ndc(central, reference.rig_point(0.0, -0.5 * h, d)).y < -0.4);
    assert!(clip(central, reference.rig_point(0.0, 0.0, d)).w > 0.0);
    assert!(clip(central, reference.rig_point(0.0, 0.0, -d)).w < 0.0);

    // The rig centre looks at the centre of the focal plane.
    let center = ndc(central, reference.focal_center());
    assert!(center.x.abs() < 1e-6 && center.y.abs() < 1e-6);

    // Index 0 is the leftmost eye: it sees a near object further to the right
    // than the rightmost eye does.
    let near_object = reference.rig_point(0.0, 0.0, 0.7 * d);
    assert!(views[0].offset_m < 0.0);
    assert!(ndc(&views[0], near_object).x > ndc(&views[views.len() - 1], near_object).x);
}

/// Textbook asymmetric frustum with depth in `[-1, 1]`, from the extents of
/// the image rectangle on the near plane.
fn frustum(left: f64, right: f64, bottom: f64, top: f64, near: f64, far: f64) -> DMat4 {
    DMat4::from_cols(
        DVec4::new(2.0 * near / (right - left), 0.0, 0.0, 0.0),
        DVec4::new(0.0, 2.0 * near / (top - bottom), 0.0, 0.0),
        DVec4::new(
            (right + left) / (right - left),
            (top + bottom) / (top - bottom),
            -(far + near) / (far - near),
            -1.0,
        ),
        DVec4::new(0.0, 0.0, -2.0 * far * near / (far - near), 0.0),
    )
}

/// Projection of an arbitrary planar screen seen from an arbitrary eye, built
/// from three screen corners (lower left, lower right, upper left) and the
/// eye, all in world space: screen basis, frustum extents by similar
/// triangles, rotation into the screen basis and translation of the eye to
/// the origin. It shares no formula with the crate: the rig is described only
/// by where the screen and the eye are.
fn screen_projection(
    lower_left: DVec3,
    lower_right: DVec3,
    upper_left: DVec3,
    eye: DVec3,
    near: f64,
    far: f64,
) -> DMat4 {
    let screen_right = (lower_right - lower_left).normalize();
    let screen_up = (upper_left - lower_left).normalize();
    let screen_normal = screen_right.cross(screen_up);
    let to_lower_left = lower_left - eye;
    let to_lower_right = lower_right - eye;
    let to_upper_left = upper_left - eye;
    let distance = -to_lower_left.dot(screen_normal);
    let scale = near / distance;
    let into_screen_basis = DMat4::from_cols(
        DVec4::new(screen_right.x, screen_up.x, screen_normal.x, 0.0),
        DVec4::new(screen_right.y, screen_up.y, screen_normal.y, 0.0),
        DVec4::new(screen_right.z, screen_up.z, screen_normal.z, 0.0),
        DVec4::W,
    );
    frustum(
        screen_right.dot(to_lower_left) * scale,
        screen_right.dot(to_lower_right) * scale,
        screen_up.dot(to_lower_left) * scale,
        screen_up.dot(to_upper_left) * scale,
        near,
        far,
    ) * into_screen_basis
        * DMat4::from_translation(-eye)
}

#[test]
fn every_view_matches_the_projection_of_the_focal_window_seen_from_its_eye() {
    let mut worst = 0.0_f64;
    for params in configurations() {
        let rig = ViewRig::new(params).expect("valid parameters");
        let reference = Reference::from_params(&params);
        let offsets = expected_offsets(&params);
        let (w, h, d) = (reference.half_w, reference.half_h, reference.d);
        let lower_left = reference.rig_point(-w, -h, d);
        let lower_right = reference.rig_point(w, -h, d);
        let upper_left = reference.rig_point(-w, h, d);
        for (view, &offset) in rig
            .views(ClipDepthRange::NegativeOneToOne)
            .iter()
            .zip(&offsets)
        {
            let expected = screen_projection(
                lower_left,
                lower_right,
                upper_left,
                reference.eye(offset),
                reference.near,
                reference.far,
            );
            let got = view_projection(view);
            let largest = expected
                .to_cols_array()
                .iter()
                .fold(0.0_f64, |largest, entry| largest.max(entry.abs()));
            // Each entry of `projection * view` is a sum of at most four
            // products of two stored entries, each rounded once to f32
            // (relative error U). 16 U of the largest entry leaves a margin
            // of about 25 over the largest difference observed (0.6 U),
            // while a wrong sign, shear or axis changes entries by order one.
            let tolerance = 16.0 * U * largest;
            for (i, (g, e)) in got
                .to_cols_array()
                .iter()
                .zip(expected.to_cols_array())
                .enumerate()
            {
                assert!(
                    (g - e).abs() <= tolerance,
                    "view {}: entry {i} of projection * view is {g:e}, expected {e:e}",
                    view.index
                );
                worst = worst.max((g - e).abs() / (U * largest));
            }
        }
    }
    assert!(worst > 0.0, "the comparison must not be vacuous");
}

#[test]
fn points_worked_out_by_hand() {
    // Identity pose, focal distance 1, vertical field of view 90 degrees
    // (tan 45 = 1) and aspect 1: the focal window is |x| <= 1, |y| <= 1 at
    // z = -1. Two views on the edges of a 90 degree cone: eyes at x = -1 and
    // x = +1. Near plane at 0.5, far plane at 4.
    let rig = ViewRig::new(ViewRigParams {
        view_count: 2,
        view_cone_rad: std::f32::consts::FRAC_PI_2,
        focal_distance_m: 1.0,
        vertical_fov_rad: std::f32::consts::FRAC_PI_2,
        aspect_ratio: 1.0,
        near_m: 0.5,
        far_m: 4.0,
        center_pose: RigPose::IDENTITY,
        spacing: ViewSpacing::EqualAngle,
        placement: ViewPlacement::EdgeAligned,
    })
    .expect("valid parameters");
    let views = rig.views(ClipDepthRange::NegativeOneToOne);
    let (left, right) = (&views[0], &views[1]);
    // tan(pi / 4) in f32 arithmetic is 1 up to a few units of 1e-8; every
    // expected value below is of order one.
    let tolerance = 1.0e-6;
    assert_close(f64::from(left.offset_m), -1.0, tolerance, "left eye");
    assert_close(f64::from(right.offset_m), 1.0, tolerance, "right eye");

    // On the axis, behind the focal plane at depth 2: the ray from the left
    // eye (-1, 0, 0) crosses z = -1 halfway, at x = -0.5; from the right eye
    // at x = +0.5. Depth: (f + n) / (f - n) - 2 f n / ((f - n) D)
    // = 4.5 / 3.5 - 4 / 7 = 5 / 7.
    let behind = DVec3::new(0.0, 0.0, -2.0);
    assert_close(ndc(left, behind).x, -0.5, tolerance, "behind, left eye");
    assert_close(ndc(right, behind).x, 0.5, tolerance, "behind, right eye");
    assert_close(ndc(left, behind).z, 5.0 / 7.0, tolerance, "depth at 2 m");
    // On the axis, in front of the focal plane at depth 0.5 (the near
    // plane): the ray from the left eye reaches z = -1 at x = -1 + 2 = +1.
    let in_front = DVec3::new(0.0, 0.0, -0.5);
    assert_close(ndc(left, in_front).x, 1.0, tolerance, "in front, left eye");
    assert_close(
        ndc(right, in_front).x,
        -1.0,
        tolerance,
        "in front, right eye",
    );
    assert_close(
        ndc(left, in_front).z,
        -1.0,
        tolerance,
        "depth at the near plane",
    );
    // On the focal plane, off the axis: the same place in both views.
    let on_plane = DVec3::new(0.25, -0.5, -1.0);
    for view in [left, right] {
        assert_close(ndc(view, on_plane).x, 0.25, tolerance, "focal plane x");
        assert_close(ndc(view, on_plane).y, -0.5, tolerance, "focal plane y");
    }
    // Depth in [0, 1] at depth 2: f / (f - n) - f n / ((f - n) D)
    // = 4 / 3.5 - 2 / 7 = 6 / 7; at the far plane, 1.
    let zero_to_one = rig.views(ClipDepthRange::ZeroToOne);
    assert_close(
        ndc(&zero_to_one[1], behind).z,
        6.0 / 7.0,
        tolerance,
        "[0, 1] depth at 2 m",
    );
    assert_close(
        ndc(&zero_to_one[0], DVec3::new(0.0, 0.0, -4.0)).z,
        1.0,
        tolerance,
        "[0, 1] depth at the far plane",
    );

    // Column-major storage, written out for the right eye (s = +1, w = 1):
    // the view matrix translates by -s along x (element 12); the projection
    // has the shear -s / w = -1 in row 0, column 2 (element 8) and the -1 of
    // the perspective divide in row 3, column 2 (element 11).
    let view = right.view.to_cols_array();
    assert_eq!(view[12], -right.offset_m);
    assert_eq!((view[0], view[5], view[10], view[15]), (1.0, 1.0, 1.0, 1.0));
    let projection = right.projection.to_cols_array();
    assert_close(f64::from(projection[0]), 1.0, tolerance, "d / w");
    assert_close(f64::from(projection[5]), 1.0, tolerance, "d / h");
    assert_close(
        f64::from(projection[8]),
        -1.0,
        tolerance,
        "shear of the right eye",
    );
    assert_close(
        f64::from(left.projection.to_cols_array()[8]),
        1.0,
        tolerance,
        "shear of the left eye",
    );
    assert_close(f64::from(projection[10]), -4.5 / 3.5, tolerance, "A");
    assert_close(f64::from(projection[14]), -4.0 / 3.5, tolerance, "B");
    assert_eq!(projection[11], -1.0);
    assert_eq!(projection[15], 0.0);
}

#[test]
fn a_narrow_field_of_view_stays_within_the_rounding_bound() {
    // The eye-space rounding error is divided by the half size of the focal
    // window, so a window much smaller than the eye offsets is the worst case
    // for the focal plane invariant. A field of view of 1e-4 rad at 1 m gives
    // a window 0.1 mm high, with eyes up to 0.3 m off the axis: the bound
    // grows to several 1e-4 of the window, and the error must stay below it.
    let params = ViewRigParams {
        view_count: 5,
        view_cone_rad: 0.6,
        focal_distance_m: 1.0,
        vertical_fov_rad: 1.0e-4,
        aspect_ratio: 16.0 / 9.0,
        near_m: 0.1,
        far_m: 10.0,
        center_pose: RigPose::IDENTITY,
        spacing: ViewSpacing::EqualAngle,
        placement: ViewPlacement::EdgeAligned,
    };
    let rig = ViewRig::new(params).expect("valid parameters");
    let reference = Reference::from_params(&params);
    let offsets = expected_offsets(&params);
    let mut worst = 0.0_f64;
    let mut largest_bound = 0.0_f64;
    for clip_depth in CLIP_RANGES {
        let views = rig.views(clip_depth);
        for fx in SAMPLES {
            for fy in SAMPLES {
                let world =
                    reference.rig_point(fx * reference.half_w, fy * reference.half_h, reference.d);
                for (view, &offset) in views.iter().zip(&offsets) {
                    let got = ndc(view, world);
                    let bound = ndc_bound(&reference, world, offset, clip_depth);
                    let what = format!("view {} at window ({fx}, {fy})", view.index);
                    assert_close(got.x, fx, SAFETY * bound.x, &format!("{what}: ndc x"));
                    assert_close(got.y, fy, SAFETY * bound.y, &format!("{what}: ndc y"));
                    worst = worst.max((got.x - fx).abs()).max((got.y - fy).abs());
                    largest_bound = largest_bound.max(bound.x).max(bound.y);
                }
            }
        }
    }
    // The bound itself must stay small against the window, or the assertions
    // above would say nothing: 1e-2 is one hundredth of the half window.
    assert!(
        largest_bound < 1.0e-2,
        "first-order bound {largest_bound:e}"
    );
    println!(
        "narrow field of view (1e-4 rad, cone 0.6 rad, 5 views): largest focal-plane error \
         {worst:.3e} of the half window; largest first-order bound {largest_bound:.3e}"
    );
}
