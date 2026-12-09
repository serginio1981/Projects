//! Serialisable description of a view set: content, JSON shape and round trip.

mod common;

use common::base_params;
use serde_json::{json, Value};
use starkpel_lightfield::{
    ClipDepthRange, DescriptionError, PixelOrigin, QuiltLayout, QuiltOrder, QuiltParams, ViewPlacement,
    ViewRig, ViewRigParams, ViewSetDescription, ViewSpacing, VIEW_SET_FORMAT_VERSION,
};

fn quilt(view_count: u32) -> QuiltLayout {
    QuiltLayout::new(QuiltParams {
        columns: 3,
        rows: 3,
        width_px: 960,
        height_px: 540,
        view_count,
        order: QuiltOrder::BottomLeft,
    })
    .expect("valid layout")
}

#[test]
fn description_carries_exactly_what_the_rig_reports() {
    let params = base_params();
    let rig = ViewRig::new(params).expect("valid parameters");
    for clip_depth in [ClipDepthRange::NegativeOneToOne, ClipDepthRange::ZeroToOne] {
        let description = rig.describe(clip_depth);
        assert_eq!(description.format_version, VIEW_SET_FORMAT_VERSION);
        assert_eq!(description.clip_depth, clip_depth);
        assert_eq!(description.params, params);
        assert_eq!(description.views, rig.views(clip_depth));
        assert_eq!(description.focal_plane_center, rig.focal_plane_center());
        assert_eq!(description.focal_plane_half_size_m, rig.focal_plane_half_size_m());
        assert_eq!(description.observer_zone_edges_rad, rig.observer_zone_edges_rad());
        assert_eq!(description.quilt, None);

        let layout = quilt(params.view_count);
        for pixel_origin in [PixelOrigin::TopLeft, PixelOrigin::BottomLeft] {
            let with_quilt = description
                .clone()
                .with_quilt(&layout, pixel_origin)
                .expect("matching view count");
            let quilt_description = with_quilt.quilt.as_ref().expect("quilt attached");
            assert_eq!(quilt_description.params, *layout.params());
            assert_eq!(quilt_description.pixel_origin, pixel_origin);
            assert_eq!(quilt_description.tile_width_px, 320);
            assert_eq!(quilt_description.tile_height_px, 180);
            assert_eq!(quilt_description.view_rects, layout.view_rects(pixel_origin));
            assert_eq!(*quilt_description, layout.describe(pixel_origin));
            // Attaching the quilt changes nothing else.
            assert_eq!(
                ViewSetDescription {
                    quilt: None,
                    ..with_quilt
                },
                description
            );
        }
        // The two pixel origins describe the same tiles with y mirrored, so
        // the rectangles of a multi-row quilt must differ.
        assert_ne!(
            layout.describe(PixelOrigin::TopLeft).view_rects,
            layout.describe(PixelOrigin::BottomLeft).view_rects
        );
    }
}

#[test]
fn quilt_for_a_different_view_count_is_rejected() {
    let rig = ViewRig::new(base_params()).expect("valid parameters");
    let error = rig
        .describe(ClipDepthRange::ZeroToOne)
        .with_quilt(&quilt(8), PixelOrigin::BottomLeft)
        .expect_err("view counts differ");
    assert_eq!(
        error,
        DescriptionError::ViewCountMismatch {
            rig_views: 9,
            quilt_views: 8
        }
    );
}

#[test]
fn json_round_trip_is_lossless() {
    let rig = ViewRig::new(ViewRigParams {
        spacing: ViewSpacing::EqualOffset,
        placement: ViewPlacement::ZoneCentered,
        ..base_params()
    })
    .expect("valid parameters");
    let description = rig
        .describe(ClipDepthRange::NegativeOneToOne)
        .with_quilt(&quilt(9), PixelOrigin::BottomLeft)
        .expect("matching view count");
    let text = serde_json::to_string(&description).expect("serialises");
    let back: ViewSetDescription = serde_json::from_str(&text).expect("deserialises");
    assert_eq!(back, description);

    // The embedded parameters rebuild the same rig on the receiving side.
    let rebuilt = ViewRig::new(back.params).expect("valid parameters");
    assert_eq!(rebuilt.views(back.clip_depth), description.views);
}

#[test]
fn json_shape_is_the_documented_one() {
    let params = base_params();
    let rig = ViewRig::new(params).expect("valid parameters");
    let description = rig
        .describe(ClipDepthRange::ZeroToOne)
        .with_quilt(&quilt(9), PixelOrigin::TopLeft)
        .expect("matching view count");
    let value = serde_json::to_value(&description).expect("serialises");

    assert_eq!(value["format_version"], json!(1));
    assert_eq!(value["clip_depth"], json!("zero_to_one"));
    assert_eq!(value["params"]["view_count"], json!(9));
    assert_eq!(value["params"]["spacing"], json!("equal_angle"));
    assert_eq!(value["params"]["placement"], json!("edge_aligned"));
    assert_eq!(value["params"]["center_pose"]["position"].as_array().map(Vec::len), Some(3));
    // Quaternion as [x, y, z, w].
    let orientation = value["params"]["center_pose"]["orientation"]
        .as_array()
        .expect("orientation array");
    assert_eq!(orientation.len(), 4);
    assert_eq!(orientation[3].as_f64(), Some(f64::from(params.center_pose.orientation.w)));
    assert_eq!(value["focal_plane_center"].as_array().map(Vec::len), Some(3));
    assert_eq!(value["focal_plane_half_size_m"].as_array().map(Vec::len), Some(2));
    assert_eq!(value["observer_zone_edges_rad"].as_array().map(Vec::len), Some(10));

    let views = value["views"].as_array().expect("views array");
    assert_eq!(views.len(), 9);
    for (json_view, view) in views.iter().zip(&description.views) {
        assert_eq!(json_view["index"], json!(view.index));
        assert_eq!(json_view["offset_m"].as_f64(), Some(f64::from(view.offset_m)));
        assert_eq!(json_view["angle_rad"].as_f64(), Some(f64::from(view.angle_rad)));
        // Matrices are flat arrays of 16 numbers in column-major order: the
        // translation of the view matrix is at positions 12..15 and the -1 of
        // the perspective divide at position 11 (column 2, row 3).
        let matrix = |name: &str| -> Vec<f64> {
            json_view[name]
                .as_array()
                .expect("matrix array")
                .iter()
                .map(|entry| entry.as_f64().expect("number"))
                .collect()
        };
        let (view_matrix, projection) = (matrix("view"), matrix("projection"));
        assert_eq!(view_matrix.len(), 16);
        assert_eq!(projection.len(), 16);
        assert_eq!(view_matrix[12], f64::from(view.view.w_axis.x));
        assert_eq!(view_matrix[13], f64::from(view.view.w_axis.y));
        assert_eq!(view_matrix[14], f64::from(view.view.w_axis.z));
        assert_eq!(view_matrix[15], 1.0);
        assert_eq!(projection[11], -1.0);
        assert_eq!(projection[8], f64::from(view.projection.z_axis.x));
        assert_eq!(projection[15], 0.0);
    }

    let quilt = &value["quilt"];
    assert_eq!(quilt["params"]["order"], json!("bottom_left"));
    assert_eq!(quilt["pixel_origin"], json!("top_left"));
    assert_eq!(quilt["tile_width_px"], json!(320));
    assert_eq!(quilt["view_rects"].as_array().map(Vec::len), Some(9));
    // View 0 of a bottom-left quilt, in top-left pixel coordinates.
    assert_eq!(
        quilt["view_rects"][0],
        json!({ "x": 0, "y": 360, "width": 320, "height": 180 })
    );

    // Without a quilt the field is null.
    let bare = serde_json::to_value(rig.describe(ClipDepthRange::ZeroToOne)).expect("serialises");
    assert_eq!(bare["quilt"], Value::Null);
}

#[test]
fn rig_parameters_deserialise_with_defaults_and_reject_unknown_fields() {
    let mut value = serde_json::to_value(base_params()).expect("serialises");
    let object = value.as_object_mut().expect("object");
    object.remove("spacing");
    object.remove("placement");
    let params: ViewRigParams = serde_json::from_value(value.clone()).expect("defaults apply");
    assert_eq!(params.spacing, ViewSpacing::EqualAngle);
    assert_eq!(params.placement, ViewPlacement::EdgeAligned);
    assert_eq!(params, base_params());

    value
        .as_object_mut()
        .expect("object")
        .insert("spacin".to_owned(), json!("equal_offset"));
    assert!(serde_json::from_value::<ViewRigParams>(value).is_err());

    // Deserialised parameters are plain data: validation happens in `new`.
    let mut invalid = serde_json::to_value(base_params()).expect("serialises");
    invalid["view_count"] = json!(0);
    let params: ViewRigParams = serde_json::from_value(invalid).expect("plain data");
    assert!(ViewRig::new(params).is_err());

    let quilt_json = json!({
        "columns": 4, "rows": 2, "width_px": 64, "height_px": 32,
        "view_count": 8, "order": "top_left"
    });
    let quilt_params: QuiltParams = serde_json::from_value(quilt_json).expect("deserialises");
    assert_eq!(quilt_params.order, QuiltOrder::TopLeft);
    assert!(QuiltLayout::new(quilt_params).is_ok());
}
