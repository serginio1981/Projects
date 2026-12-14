//! Serialisable description of a view set: content, JSON shape, round trip,
//! strict deserialisation and `validate`. The comparison with the JSON schema
//! of the contract is in `contract.rs`.

mod common;

use common::base_params;
use serde_json::{json, Value};
use starkpel_lightfield::{
    ClipDepthRange, DescriptionError, PixelOrigin, QuiltError, QuiltLayout, QuiltOrder,
    QuiltParams, RigError, ViewPlacement, ViewRig, ViewRigParams, ViewSetDescription, ViewSpacing,
    VIEW_SET_FORMAT_VERSION,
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
        assert_eq!(
            description.focal_plane_half_size_m,
            rig.focal_plane_half_size_m()
        );
        assert_eq!(
            description.observer_zone_edges_rad,
            rig.observer_zone_edges_rad()
        );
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
            assert_eq!(
                quilt_description.view_rects,
                layout.view_rects(pixel_origin)
            );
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
    assert_eq!(
        value["params"]["center_pose"]["position"]
            .as_array()
            .map(Vec::len),
        Some(3)
    );
    // Quaternion as [x, y, z, w].
    let orientation = value["params"]["center_pose"]["orientation"]
        .as_array()
        .expect("orientation array");
    assert_eq!(orientation.len(), 4);
    assert_eq!(
        orientation[3].as_f64(),
        Some(f64::from(params.center_pose.orientation.w))
    );
    assert_eq!(
        value["focal_plane_center"].as_array().map(Vec::len),
        Some(3)
    );
    assert_eq!(
        value["focal_plane_half_size_m"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(
        value["observer_zone_edges_rad"].as_array().map(Vec::len),
        Some(10)
    );

    let views = value["views"].as_array().expect("views array");
    assert_eq!(views.len(), 9);
    for (json_view, view) in views.iter().zip(&description.views) {
        assert_eq!(json_view["index"], json!(view.index));
        assert_eq!(
            json_view["offset_m"].as_f64(),
            Some(f64::from(view.offset_m))
        );
        assert_eq!(
            json_view["angle_rad"].as_f64(),
            Some(f64::from(view.angle_rad))
        );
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

    // Without a quilt the member is still written, as null. (Indexing a
    // `Value` with a missing key also yields `Null`, hence the explicit
    // lookup.)
    let bare = serde_json::to_value(rig.describe(ClipDepthRange::ZeroToOne)).expect("serialises");
    assert_eq!(
        bare.as_object().expect("object").get("quilt"),
        Some(&Value::Null)
    );
    let text = serde_json::to_string(&rig.describe(ClipDepthRange::ZeroToOne)).expect("serialises");
    assert!(text.ends_with(",\"quilt\":null}"), "{text}");

    // The top-level members are exactly the ones of the contract.
    let mut keys: Vec<&str> = value
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "clip_depth",
            "focal_plane_center",
            "focal_plane_half_size_m",
            "format_version",
            "observer_zone_edges_rad",
            "params",
            "quilt",
            "views",
        ]
    );
    assert_eq!(quilt["tile_height_px"], json!(180));
}

#[test]
fn parameters_require_every_member_and_reject_unknown_ones() {
    // The contract lists every member of the rig parameters as required,
    // `spacing` and `placement` included, and closes every object.
    let full = serde_json::to_value(base_params()).expect("serialises");
    assert_eq!(
        serde_json::from_value::<ViewRigParams>(full.clone()).expect("round trip"),
        base_params()
    );
    let keys: Vec<String> = full.as_object().expect("object").keys().cloned().collect();
    assert_eq!(keys.len(), 10);
    for key in keys {
        let mut value = full.clone();
        value.as_object_mut().expect("object").remove(&key);
        assert!(
            serde_json::from_value::<ViewRigParams>(value).is_err(),
            "`{key}` must be required"
        );
    }
    let mut value = full.clone();
    value["spacin"] = json!("equal_offset");
    assert!(serde_json::from_value::<ViewRigParams>(value).is_err());
    let mut value = full.clone();
    value["center_pose"]["scale"] = json!(1.0);
    assert!(serde_json::from_value::<ViewRigParams>(value).is_err());
    for key in ["position", "orientation"] {
        let mut value = full.clone();
        value["center_pose"]
            .as_object_mut()
            .expect("object")
            .remove(key);
        assert!(serde_json::from_value::<ViewRigParams>(value).is_err());
    }

    // Deserialised parameters are plain data: validation happens in `new`.
    let mut invalid = full.clone();
    invalid["view_count"] = json!(0);
    let params: ViewRigParams = serde_json::from_value(invalid).expect("plain data");
    assert!(ViewRig::new(params).is_err());

    let quilt_json = json!({
        "columns": 4, "rows": 2, "width_px": 64, "height_px": 32,
        "view_count": 8, "order": "top_left"
    });
    let quilt_params: QuiltParams =
        serde_json::from_value(quilt_json.clone()).expect("deserialises");
    assert_eq!(quilt_params.order, QuiltOrder::TopLeft);
    assert!(QuiltLayout::new(quilt_params).is_ok());
    for key in [
        "columns",
        "rows",
        "width_px",
        "height_px",
        "view_count",
        "order",
    ] {
        let mut value = quilt_json.clone();
        value.as_object_mut().expect("object").remove(key);
        assert!(
            serde_json::from_value::<QuiltParams>(value).is_err(),
            "`{key}` must be required"
        );
    }
    let mut value = quilt_json;
    value["padding_px"] = json!(0);
    assert!(serde_json::from_value::<QuiltParams>(value).is_err());
}

/// A description with a quilt, as the starting point of the edit tests.
fn described() -> ViewSetDescription {
    ViewRig::new(base_params())
        .expect("valid parameters")
        .describe(ClipDepthRange::NegativeOneToOne)
        .with_quilt(&quilt(9), PixelOrigin::BottomLeft)
        .expect("matching view count")
}

#[test]
fn validate_accepts_what_the_crate_describes_and_rejects_edited_descriptions() {
    let valid = described();
    assert_eq!(valid.validate(), Ok(()));
    assert_eq!(
        ViewSetDescription {
            quilt: None,
            ..valid.clone()
        }
        .validate(),
        Ok(())
    );

    let rejected = |edit: fn(&mut ViewSetDescription)| {
        let mut description = described();
        edit(&mut description);
        description
            .validate()
            .expect_err("the edited description must be rejected")
    };
    let field_of = |error: DescriptionError| match error {
        DescriptionError::Inconsistent { field, .. } => field,
        other => panic!("expected an inconsistency, got {other:?}"),
    };

    assert_eq!(
        rejected(|d| d.format_version = 2),
        DescriptionError::UnsupportedFormatVersion {
            got: 2,
            expected: VIEW_SET_FORMAT_VERSION
        }
    );
    assert_eq!(
        rejected(|d| d.params.view_cone_rad = 0.0),
        DescriptionError::InvalidRigParams(RigError::ViewConeOutOfRange { got: 0.0 })
    );
    assert_eq!(
        rejected(|d| d.params.center_pose.position.x = 2.0e6),
        DescriptionError::InvalidRigParams(RigError::PositionOutOfRange { limit_m: 1.0e6 })
    );
    assert_eq!(
        rejected(|d| d.quilt.as_mut().expect("quilt").params.columns = 0),
        DescriptionError::InvalidQuiltParams(QuiltError::EmptyGrid {
            columns: 0,
            rows: 3
        })
    );
    assert_eq!(
        rejected(|d| d.quilt = Some(quilt(8).describe(PixelOrigin::BottomLeft))),
        DescriptionError::ViewCountMismatch {
            rig_views: 9,
            quilt_views: 8
        }
    );

    type Edit = fn(&mut ViewSetDescription);
    let inconsistencies: [(&str, Edit); 22] = [
        ("focal_plane_center", |d| d.focal_plane_center.y = f32::NAN),
        ("focal_plane_center", |d| d.focal_plane_center.z = -1.5e6),
        ("focal_plane_half_size_m", |d| {
            d.focal_plane_half_size_m.x = 0.0
        }),
        ("focal_plane_half_size_m", |d| {
            d.focal_plane_half_size_m.y = -0.2
        }),
        ("focal_plane_half_size_m", |d| {
            d.focal_plane_half_size_m.y = f32::INFINITY
        }),
        ("observer_zone_edges_rad", |d| {
            d.observer_zone_edges_rad.pop();
        }),
        ("observer_zone_edges_rad", |d| {
            d.observer_zone_edges_rad.swap(3, 4)
        }),
        ("observer_zone_edges_rad", |d| {
            d.observer_zone_edges_rad[4] = f32::NAN
        }),
        ("observer_zone_edges_rad", |d| {
            d.observer_zone_edges_rad[0] *= 1.5
        }),
        ("observer_zone_edges_rad", |d| {
            d.observer_zone_edges_rad[9] *= 0.999
        }),
        ("views", |d| {
            d.views.pop();
        }),
        ("views", |d| d.views.push(d.views[8])),
        ("views[].index", |d| d.views[4].index = 5),
        ("views[].index", |d| d.views.swap(1, 2)),
        ("views[].offset_m", |d| {
            d.views[0].offset_m = f32::NEG_INFINITY
        }),
        ("views[].angle_rad", |d| d.views[8].angle_rad = 1.6),
        ("views[].angle_rad", |d| d.views[8].angle_rad = f32::NAN),
        ("views[].view", |d| d.views[3].view.w_axis.x = f32::INFINITY),
        ("views[].projection", |d| {
            d.views[3].projection.z_axis.x = f32::NAN
        }),
        ("quilt.tile_width_px / quilt.tile_height_px", |d| {
            d.quilt.as_mut().expect("quilt").tile_height_px = 181;
        }),
        ("quilt.view_rects", |d| {
            d.quilt.as_mut().expect("quilt").view_rects[5].x += 1;
        }),
        ("quilt.view_rects", |d| {
            d.quilt.as_mut().expect("quilt").pixel_origin = PixelOrigin::TopLeft;
        }),
    ];
    for (field, edit) in inconsistencies {
        assert_eq!(field_of(rejected(edit)), field);
    }
    // The messages name the field.
    let message = rejected(|d| d.views.swap(1, 2)).to_string();
    assert!(message.contains("views[].index"), "{message}");
    let message = rejected(|d| d.params.near_m = 0.0).to_string();
    assert!(message.contains("near_m"), "{message}");
}

#[test]
fn deserialising_a_description_validates_it() {
    let valid = described();
    let document = serde_json::to_value(&valid).expect("serialises");
    assert_eq!(
        serde_json::from_value::<ViewSetDescription>(document.clone()).expect("valid"),
        valid
    );
    let rejected = |edit: fn(&mut Value)| {
        let mut edited = document.clone();
        edit(&mut edited);
        serde_json::from_value::<ViewSetDescription>(edited)
            .expect_err("the edited document must be rejected")
            .to_string()
    };
    // Shape errors come from serde...
    assert!(rejected(|d| {
        d.as_object_mut().expect("object").remove("quilt");
    })
    .contains("missing field `quilt`"));
    assert!(rejected(|d| d["comment"] = json!("x")).contains("unknown field"));
    assert!(rejected(|d| d["views"][0]["fov"] = json!(1.0)).contains("unknown field"));
    assert!(rejected(|d| d["quilt"]["view_rects"][0]["z"] = json!(0)).contains("unknown field"));
    assert!(rejected(|d| d["quilt"]["gap_px"] = json!(0)).contains("unknown field"));
    // ...and content errors from `validate`, with its message.
    assert!(rejected(|d| d["format_version"] = json!(2)).contains("unsupported format_version 2"));
    assert!(rejected(|d| d["params"]["view_count"] = json!(0)).contains("view_count"));
    assert!(rejected(|d| d["quilt"]["params"]["rows"] = json!(0)).contains("quilt"));
    // A number beyond the f32 range would otherwise become an infinity.
    assert!(rejected(|d| d["views"][2]["offset_m"] = json!(1.0e39)).contains("views[].offset_m"));
    assert!(
        rejected(|d| d["views"][2]["projection"][0] = json!(-1.0e39))
            .contains("views[].projection")
    );
    // `quilt: null` is the description without a quilt.
    let mut bare = document.clone();
    bare["quilt"] = Value::Null;
    assert_eq!(
        serde_json::from_value::<ViewSetDescription>(bare).expect("valid"),
        ViewSetDescription {
            quilt: None,
            ..valid
        }
    );
}

#[test]
fn a_member_written_twice_is_rejected() {
    // JSON Schema validators usually see only the last of two equal keys, so
    // the schema cannot say anything about this; the crate refuses the text.
    let text = serde_json::to_string(&described()).expect("serialises");
    assert!(serde_json::from_str::<ViewSetDescription>(&text).is_ok());
    for (member, repeated) in [
        (
            "\"format_version\":1,",
            "\"format_version\":1,\"format_version\":1,",
        ),
        (
            "\"clip_depth\":",
            "\"clip_depth\":\"zero_to_one\",\"clip_depth\":",
        ),
        ("\"view_count\":", "\"view_count\":1,\"view_count\":"),
        ("\"index\":0,", "\"index\":0,\"index\":0,"),
        ("\"columns\":", "\"columns\":1,\"columns\":"),
    ] {
        assert!(text.contains(member), "{member} must appear in the text");
        let error = serde_json::from_str::<ViewSetDescription>(&text.replacen(member, repeated, 1))
            .expect_err("a repeated member must be rejected")
            .to_string();
        assert!(error.contains("duplicate field"), "{member}: {error}");
    }
}
