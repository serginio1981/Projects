//! Contract test: the JSON form of `ViewSetDescription` against
//! `contracts/jsonschema/view-set-description.schema.json` and section 9 of
//! `contracts/specs/ws-protocol.md`.
//!
//! - Everything the crate describes validates against the schema.
//! - The crate reproduces the valid examples of the contract and rejects the
//!   invalid ones.
//! - On single edits of a valid document the strict deserialiser and the
//!   schema agree, except where the crate is deliberately stricter (the
//!   constraints the schema cannot express, and integers written as floats)
//!   and for decimals within half an `f32` step of a bound, which the crate
//!   judges after rounding them to `f32`.

mod common;

use common::{base_params, rolled_params, CLIP_RANGES, DISTRIBUTIONS};
use glam::{Quat, Vec3};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use serde_json::{json, Value};
use starkpel_lightfield::{
    ClipDepthRange, PixelOrigin, QuiltLayout, QuiltOrder, QuiltParams, RigError, RigPose,
    ViewPlacement, ViewRig, ViewRigParams, ViewSetDescription, ViewSpacing, MAX_COORDINATE_M,
    MAX_VIEW_COUNT,
};

const CONTRACTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../contracts");
const SCHEMA_NAME: &str = "view-set-description";

fn read_json(relative: &str) -> Value {
    let path = format!("{CONTRACTS}/{relative}");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// Validator for the contract schema. The schema refers to the shared
/// definitions by URN, so `common` is registered under its `$id`; nothing is
/// fetched.
fn schema_validator() -> jsonschema::Validator {
    let schema = read_json(&format!("jsonschema/{SCHEMA_NAME}.schema.json"));
    let shared = read_json("jsonschema/common.schema.json");
    let shared_id = shared["$id"]
        .as_str()
        .expect("common has an $id")
        .to_owned();
    jsonschema::options()
        .with_resource(
            shared_id,
            jsonschema::Resource::from_contents(shared).expect("common is a schema resource"),
        )
        .build(&schema)
        .expect("the contract schema compiles")
}

fn schema_errors(validator: &jsonschema::Validator, document: &Value) -> Vec<String> {
    validator
        .iter_errors(document)
        .map(|error| format!("{} at `{}`", error, error.instance_path))
        .collect()
}

/// The document as it travels: serialised to text and parsed back.
fn wire(description: &ViewSetDescription) -> Value {
    let text = serde_json::to_string(description).expect("serialises");
    serde_json::from_str(&text).expect("the serialised text is JSON")
}

fn parse(document: &Value) -> Result<ViewSetDescription, serde_json::Error> {
    serde_json::from_value(document.clone())
}

/// Sorted names of the `.json` example files of one kind (`valid`/`invalid`).
fn example_names(kind: &str) -> Vec<String> {
    let directory = format!("{CONTRACTS}/examples/{kind}/{SCHEMA_NAME}");
    let mut names: Vec<String> = std::fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("{directory}: {error}"))
        .map(|entry| {
            entry
                .expect("directory entry")
                .file_name()
                .into_string()
                .expect("utf-8")
        })
        .filter(|name| name.ends_with(".json") && name != "expectations.json")
        .collect();
    names.sort();
    names
}

fn table_top(view_count: u32) -> ViewRigParams {
    ViewRigParams {
        view_count,
        ..base_params()
    }
}

/// Asserts that the crate's output passes the schema (as text and through
/// `to_value`), survives the strict round trip and passes `validate`.
#[track_caller]
fn assert_conforms(
    validator: &jsonschema::Validator,
    description: &ViewSetDescription,
    what: &str,
) {
    let document = wire(description);
    let errors = schema_errors(validator, &document);
    assert!(
        errors.is_empty(),
        "{what}: the schema rejects the crate's output: {errors:#?}"
    );
    // `to_value` widens each f32 to f64 instead of printing its shortest
    // decimal form; a consumer may see either.
    let widened = serde_json::to_value(description).expect("serialises");
    let errors = schema_errors(validator, &widened);
    assert!(
        errors.is_empty(),
        "{what}: the schema rejects the widened output: {errors:#?}"
    );
    description
        .validate()
        .unwrap_or_else(|error| panic!("{what}: validate() rejects the crate's output: {error}"));
    let back = parse(&document).unwrap_or_else(|error| panic!("{what}: round trip: {error}"));
    assert_eq!(&back, description, "{what}: round trip");
}

/// Structural equality with a small tolerance on non-integer numbers: the
/// trigonometric functions of another platform may differ in the last bit.
#[track_caller]
fn assert_json_close(actual: &Value, expected: &Value, path: &str) {
    match (actual, expected) {
        (Value::Object(a), Value::Object(e)) => {
            let (a_keys, e_keys): (Vec<_>, Vec<_>) = (a.keys().collect(), e.keys().collect());
            assert_eq!(a_keys, e_keys, "{path}: members differ");
            for (key, value) in a {
                assert_json_close(value, &e[key], &format!("{path}/{key}"));
            }
        }
        (Value::Array(a), Value::Array(e)) => {
            assert_eq!(a.len(), e.len(), "{path}: lengths differ");
            for (index, (a, e)) in a.iter().zip(e).enumerate() {
                assert_json_close(a, e, &format!("{path}/{index}"));
            }
        }
        (Value::Number(a), Value::Number(e)) => {
            if a.is_u64() || e.is_u64() {
                assert_eq!(a, e, "{path}: integers differ");
            } else {
                let (a, e) = (a.as_f64().expect("number"), e.as_f64().expect("number"));
                let tolerance = 4.0 * f64::from(f32::EPSILON) * a.abs().max(e.abs()) + 1.0e-7;
                assert!((a - e).abs() <= tolerance, "{path}: {a} differs from {e}");
            }
        }
        _ => assert_eq!(actual, expected, "{path}"),
    }
}

#[test]
fn everything_the_crate_describes_is_valid_against_the_schema() {
    let validator = schema_validator();
    let mut documents = 0_u32;

    // Every distribution, view counts from one to the maximum, both depth
    // conventions, without a quilt and with every order and pixel origin.
    for base in [base_params(), rolled_params()] {
        for (spacing, placement) in DISTRIBUTIONS {
            for view_count in [1, 2, 5, 8, 45, MAX_VIEW_COUNT] {
                let params = ViewRigParams {
                    view_count,
                    spacing,
                    placement,
                    ..base
                };
                let rig = ViewRig::new(params).expect("valid parameters");
                for clip_depth in CLIP_RANGES {
                    let bare = rig.describe(clip_depth);
                    let what =
                        format!("{spacing:?}/{placement:?}, {view_count} views, {clip_depth:?}");
                    assert_eq!(wire(&bare)["quilt"], Value::Null);
                    assert_conforms(&validator, &bare, &what);
                    documents += 1;
                    for order in [QuiltOrder::BottomLeft, QuiltOrder::TopLeft] {
                        for pixel_origin in [PixelOrigin::BottomLeft, PixelOrigin::TopLeft] {
                            // A grid with unused cells in its last row.
                            let columns = (view_count as f32).sqrt().ceil() as u32 + 1;
                            let rows = view_count.div_ceil(columns);
                            let layout = QuiltLayout::new(QuiltParams {
                                columns,
                                rows,
                                width_px: columns * 96,
                                height_px: rows * 54,
                                view_count,
                                order,
                            })
                            .expect("valid layout");
                            let with_quilt = bare
                                .clone()
                                .with_quilt(&layout, pixel_origin)
                                .expect("matching view count");
                            assert_conforms(
                                &validator,
                                &with_quilt,
                                &format!("{what}, quilt {order:?}/{pixel_origin:?}"),
                            );
                            documents += 1;
                        }
                    }
                }
            }
        }
    }

    // Parameters at the edges of what `ViewRig::new` accepts.
    let below_pi = f32::from_bits(std::f32::consts::PI.to_bits() - 1);
    let boundary_rigs = [
        (
            "widest cone and field of view",
            ViewRigParams {
                view_cone_rad: below_pi,
                vertical_fov_rad: below_pi,
                ..table_top(MAX_VIEW_COUNT)
            },
        ),
        (
            "widest cone, equal offsets",
            ViewRigParams {
                view_cone_rad: below_pi,
                spacing: ViewSpacing::EqualOffset,
                ..table_top(MAX_VIEW_COUNT)
            },
        ),
        (
            "narrow cone and field of view",
            ViewRigParams {
                view_cone_rad: 1.0e-6,
                vertical_fov_rad: 1.0e-4,
                ..table_top(4)
            },
        ),
        (
            "extreme aspect ratios",
            ViewRigParams {
                aspect_ratio: 1.0e-6,
                ..table_top(3)
            },
        ),
        (
            "extreme aspect ratios",
            ViewRigParams {
                aspect_ratio: 1.0e30,
                ..table_top(3)
            },
        ),
        (
            "tiny lengths",
            ViewRigParams {
                focal_distance_m: 1.0e-30,
                near_m: 1.0e-31,
                far_m: 1.0e-29,
                center_pose: RigPose::IDENTITY,
                ..table_top(4)
            },
        ),
        (
            "subnormal lengths",
            ViewRigParams {
                focal_distance_m: 1.0e-40,
                near_m: 1.0e-41,
                far_m: 1.0e-39,
                center_pose: RigPose::IDENTITY,
                ..table_top(4)
            },
        ),
        (
            "far plane at the largest f32",
            ViewRigParams {
                far_m: f32::MAX,
                ..table_top(3)
            },
        ),
        (
            "focal plane on the near plane",
            ViewRigParams {
                near_m: base_params().focal_distance_m,
                ..table_top(3)
            },
        ),
        (
            "focal plane on the far plane",
            ViewRigParams {
                far_m: base_params().focal_distance_m,
                ..table_top(3)
            },
        ),
        (
            "huge quaternion",
            ViewRigParams {
                center_pose: RigPose {
                    position: Vec3::ZERO,
                    orientation: Quat::from_xyzw(3.0e38, -3.0e38, 3.0e38, 3.0e38),
                },
                ..table_top(3)
            },
        ),
        (
            "rig on the coordinate bound",
            ViewRigParams {
                center_pose: RigPose {
                    position: Vec3::new(MAX_COORDINATE_M, -MAX_COORDINATE_M, 0.0),
                    orientation: Quat::IDENTITY,
                },
                ..table_top(3)
            },
        ),
        (
            "focal plane centre on the coordinate bound",
            ViewRigParams {
                focal_distance_m: MAX_COORDINATE_M,
                near_m: 1.0,
                far_m: 2.0e6,
                center_pose: RigPose::IDENTITY,
                ..table_top(3)
            },
        ),
    ];
    for (what, params) in boundary_rigs {
        let rig = ViewRig::new(params).unwrap_or_else(|error| panic!("{what}: {error}"));
        for clip_depth in CLIP_RANGES {
            assert_conforms(&validator, &rig.describe(clip_depth), what);
            documents += 1;
        }
    }

    // Pseudo-random rigs, fixed seed.
    let mut rng = ChaCha8Rng::seed_from_u64(0x434F_4E54_5241_4354);
    for case in 0..300 {
        let focal_distance_m = rng.gen_range(0.2_f32..3.0);
        let params = ViewRigParams {
            view_count: rng.gen_range(1..=64),
            view_cone_rad: rng.gen_range(0.05_f32..3.0),
            focal_distance_m,
            vertical_fov_rad: rng.gen_range(0.05_f32..3.0),
            aspect_ratio: rng.gen_range(0.2_f32..4.0),
            near_m: focal_distance_m * rng.gen_range(0.05_f32..1.0),
            far_m: focal_distance_m * rng.gen_range(1.01_f32..50.0),
            center_pose: RigPose {
                position: Vec3::new(
                    rng.gen_range(-3.0_f32..3.0),
                    rng.gen_range(-3.0_f32..3.0),
                    rng.gen_range(-3.0_f32..3.0),
                ),
                orientation: Quat::from_xyzw(
                    rng.gen_range(-1.0_f32..1.0),
                    rng.gen_range(-1.0_f32..1.0),
                    rng.gen_range(-1.0_f32..1.0),
                    rng.gen_range(0.1_f32..1.0),
                ),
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
        };
        let rig = ViewRig::new(params)
            .unwrap_or_else(|error| panic!("case {case}: {params:?} rejected: {error}"));
        for clip_depth in CLIP_RANGES {
            assert_conforms(
                &validator,
                &rig.describe(clip_depth),
                &format!("random case {case}"),
            );
            documents += 1;
        }
    }
    println!(
        "contract test: {documents} documents produced by the crate validated against the schema"
    );
    assert!(documents > 1000);
}

#[test]
fn rigs_the_contract_cannot_describe_are_rejected_at_construction() {
    // The contract bounds every coordinate of the rig position and of the
    // focal plane centre. A rig outside those bounds used to be accepted and
    // serialised to a document the schema rejects.
    let validator = schema_validator();
    let just_outside = f32::from_bits(MAX_COORDINATE_M.to_bits() + 1);
    let at = |position: Vec3| ViewRigParams {
        center_pose: RigPose {
            position,
            orientation: Quat::IDENTITY,
        },
        ..table_top(4)
    };
    let d = base_params().focal_distance_m;

    for (axis, sign) in [(0, 1.0), (1, -1.0), (2, 1.0)] {
        let mut position = Vec3::ZERO;
        position[axis] = sign * just_outside;
        assert_eq!(
            ViewRig::new(at(position)).expect_err("outside the contract range"),
            RigError::PositionOutOfRange {
                limit_m: MAX_COORDINATE_M
            }
        );
        position[axis] = sign * 1.0e30;
        assert_eq!(
            ViewRig::new(at(position)).expect_err("outside the contract range"),
            RigError::PositionOutOfRange {
                limit_m: MAX_COORDINATE_M
            }
        );
    }
    // The rig is inside but looks at a focal plane centred outside.
    for params in [
        at(Vec3::new(0.0, 0.0, -MAX_COORDINATE_M + d / 2.0)),
        ViewRigParams {
            focal_distance_m: 1.0e7,
            near_m: 1.0,
            far_m: 1.0e8,
            ..at(Vec3::ZERO)
        },
    ] {
        assert_eq!(
            ViewRig::new(params).expect_err("focal plane centre outside the contract range"),
            RigError::FocalPlaneCenterOutOfRange {
                limit_m: MAX_COORDINATE_M
            }
        );
    }
    // Exactly on the bound is still describable.
    let rig = ViewRig::new(at(Vec3::new(MAX_COORDINATE_M, 0.0, -MAX_COORDINATE_M + d)))
        .expect("on the bound");
    let description = rig.describe(ClipDepthRange::ZeroToOne);
    assert_eq!(description.focal_plane_center.z, -MAX_COORDINATE_M);
    assert_conforms(&validator, &description, "rig on the bound");

    // And the schema does reject what the crate now refuses to build.
    let mut document = wire(&description);
    document["params"]["center_pose"]["position"][0] = json!(just_outside);
    assert!(!validator.is_valid(&document));
    assert!(parse(&document).is_err());
    let mut document = wire(&description);
    document["focal_plane_center"][2] = json!(-just_outside);
    assert!(!validator.is_valid(&document));
    assert!(parse(&document).is_err());
}

#[test]
fn the_crate_reproduces_the_valid_examples_of_the_contract() {
    let validator = schema_validator();
    let names = example_names("valid");
    assert!(
        names.len() >= 3,
        "expected the contract examples, found {names:?}"
    );
    let (mut with_quilt, mut without_quilt) = (0, 0);
    for name in names {
        let document = read_json(&format!("examples/valid/{SCHEMA_NAME}/{name}"));
        let errors = schema_errors(&validator, &document);
        assert!(errors.is_empty(), "{name}: {errors:#?}");

        // The strict deserialiser accepts it...
        let parsed = parse(&document).unwrap_or_else(|error| panic!("{name}: {error}"));
        parsed
            .validate()
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        // ...writes the same document back...
        assert_json_close(&wire(&parsed), &document, &name);

        // ...and the geometry rebuilt from the embedded parameters alone is
        // the one in the file.
        let rig = ViewRig::new(parsed.params).unwrap_or_else(|error| panic!("{name}: {error}"));
        let mut rebuilt = rig.describe(parsed.clip_depth);
        match &parsed.quilt {
            Some(quilt) => {
                let layout = QuiltLayout::new(quilt.params)
                    .unwrap_or_else(|error| panic!("{name}: {error}"));
                rebuilt = rebuilt
                    .with_quilt(&layout, quilt.pixel_origin)
                    .unwrap_or_else(|error| panic!("{name}: {error}"));
                with_quilt += 1;
            }
            None => without_quilt += 1,
        }
        assert_json_close(&wire(&rebuilt), &document, &name);
    }
    assert!(with_quilt >= 1 && without_quilt >= 1);
}

#[test]
fn the_invalid_examples_of_the_contract_are_rejected() {
    let validator = schema_validator();
    let names = example_names("invalid");
    // Every example is listed in the machine-readable expectations.
    let expectations = read_json(&format!("examples/invalid/{SCHEMA_NAME}/expectations.json"));
    let mut listed: Vec<&String> = expectations.as_object().expect("object").keys().collect();
    listed.sort();
    assert_eq!(listed, names.iter().collect::<Vec<_>>());
    assert!(
        names.len() >= 6,
        "expected the contract examples, found {names:?}"
    );
    for name in names {
        let document = read_json(&format!("examples/invalid/{SCHEMA_NAME}/{name}"));
        assert!(
            !validator.is_valid(&document),
            "{name}: the schema accepts it"
        );
        let result = parse(&document);
        assert!(
            result.is_err(),
            "{name}: the crate accepts a document the contract rejects"
        );
    }
}

/// A valid document with a quilt, as the starting point of the edit tests.
fn valid_document() -> Value {
    let rig = ViewRig::new(table_top(5)).expect("valid parameters");
    let layout = QuiltLayout::new(QuiltParams {
        columns: 3,
        rows: 2,
        width_px: 960,
        height_px: 360,
        view_count: 5,
        order: QuiltOrder::BottomLeft,
    })
    .expect("valid layout");
    wire(
        &rig.describe(ClipDepthRange::NegativeOneToOne)
            .with_quilt(&layout, PixelOrigin::TopLeft)
            .expect("matching view count"),
    )
}

/// JSON pointers of every object of [`valid_document`] (one view and one
/// rectangle stand for all of them).
const OBJECTS: [&str; 7] = [
    "",
    "/params",
    "/params/center_pose",
    "/views/3",
    "/quilt",
    "/quilt/params",
    "/quilt/view_rects/4",
];

#[test]
fn every_member_is_required_and_no_other_is_accepted() {
    let validator = schema_validator();
    let base = valid_document();
    assert!(validator.is_valid(&base));
    assert!(parse(&base).is_ok());
    let mut edits = 0;
    for pointer in OBJECTS {
        let keys: Vec<String> = base
            .pointer(pointer)
            .and_then(Value::as_object)
            .unwrap_or_else(|| panic!("no object at `{pointer}`"))
            .keys()
            .cloned()
            .collect();
        assert!(!keys.is_empty());
        for key in keys {
            let mut document = base.clone();
            document
                .pointer_mut(pointer)
                .and_then(Value::as_object_mut)
                .expect("object")
                .remove(&key);
            assert!(
                !validator.is_valid(&document),
                "schema: `{pointer}/{key}` is required"
            );
            assert!(
                parse(&document).is_err(),
                "crate: `{pointer}/{key}` is required"
            );
            edits += 1;
        }
        let mut document = base.clone();
        document
            .pointer_mut(pointer)
            .and_then(Value::as_object_mut)
            .expect("object")
            .insert("unexpected".to_owned(), json!(1));
        assert!(
            !validator.is_valid(&document),
            "schema: unknown member at `{pointer}`"
        );
        assert!(
            parse(&document).is_err(),
            "crate: unknown member at `{pointer}`"
        );
        edits += 1;
    }
    // 8 + 10 + 2 + 5 + 5 + 6 + 4 members and one unknown member per object.
    assert_eq!(edits, 40 + OBJECTS.len());
}

#[test]
fn values_the_schema_rejects_are_rejected_by_the_crate() {
    let validator = schema_validator();
    let base = valid_document();
    let just_above_half_pi = f32::from_bits(std::f32::consts::FRAC_PI_2.to_bits() + 1);
    let edits: Vec<(&str, Value)> = vec![
        ("/format_version", json!(0)),
        ("/format_version", json!(2)),
        ("/format_version", json!("1")),
        ("/clip_depth", json!("reversed")),
        ("/clip_depth", json!(null)),
        ("/params/view_count", json!(0)),
        ("/params/view_count", json!(MAX_VIEW_COUNT + 1)),
        ("/params/view_count", json!(-5)),
        ("/params/view_cone_rad", json!(0.0)),
        ("/params/view_cone_rad", json!(std::f32::consts::PI)),
        ("/params/view_cone_rad", json!(-0.5)),
        ("/params/vertical_fov_rad", json!(0.0)),
        ("/params/vertical_fov_rad", json!(std::f32::consts::PI)),
        ("/params/focal_distance_m", json!(0.0)),
        ("/params/focal_distance_m", json!(1.0e39)),
        ("/params/aspect_ratio", json!(0.0)),
        ("/params/aspect_ratio", json!(-1.0)),
        ("/params/near_m", json!(0.0)),
        ("/params/far_m", json!(-1.0)),
        ("/params/far_m", json!(1.0e39)),
        ("/params/spacing", json!("equal")),
        ("/params/placement", json!("centered")),
        ("/params/center_pose/position", json!([0.0, 0.0])),
        ("/params/center_pose/position", json!([0.0, 0.0, 0.0, 0.0])),
        ("/params/center_pose/position/1", json!(1.5e6)),
        ("/params/center_pose/position/1", json!("0")),
        ("/params/center_pose/orientation", json!([0.0, 0.0, 1.0])),
        (
            "/params/center_pose/orientation",
            json!([0.0, 0.0, 0.0, 1.0, 0.0]),
        ),
        ("/params/center_pose/orientation/3", json!(1.0e39)),
        ("/focal_plane_center", json!([0.0, 0.0])),
        ("/focal_plane_center/2", json!(-1.5e6)),
        ("/focal_plane_half_size_m", json!([0.1])),
        ("/focal_plane_half_size_m", json!([0.1, 0.1, 0.1])),
        ("/focal_plane_half_size_m/0", json!(0.0)),
        ("/focal_plane_half_size_m/1", json!(-0.1)),
        ("/focal_plane_half_size_m/1", json!(1.0e39)),
        ("/observer_zone_edges_rad", json!([0.0])),
        ("/observer_zone_edges_rad/2", json!(2.0)),
        ("/observer_zone_edges_rad/2", json!(null)),
        ("/views", json!([])),
        ("/views", json!({})),
        ("/views/1/index", json!(-1)),
        ("/views/1/index", json!(MAX_VIEW_COUNT)),
        ("/views/1/offset_m", json!(1.0e39)),
        ("/views/1/offset_m", json!("0.1")),
        ("/views/1/angle_rad", json!(just_above_half_pi)),
        ("/views/1/angle_rad", json!(-2.0)),
        (
            "/views/1/view",
            json!([1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0]),
        ),
        ("/views/1/view/12", json!(-1.0e39)),
        ("/views/1/view/3", json!(null)),
        ("/views/1/projection/0", json!(1.0e39)),
        ("/quilt", json!(false)),
        ("/quilt/params/columns", json!(0)),
        ("/quilt/params/rows", json!(0)),
        ("/quilt/params/width_px", json!(0)),
        ("/quilt/params/height_px", json!(0)),
        ("/quilt/params/width_px", json!(4_294_967_296_u64)),
        ("/quilt/params/view_count", json!(0)),
        ("/quilt/params/order", json!("bottom_right")),
        ("/quilt/pixel_origin", json!("center")),
        ("/quilt/tile_width_px", json!(0)),
        ("/quilt/tile_height_px", json!(0)),
        ("/quilt/view_rects", json!([])),
        ("/quilt/view_rects/0/x", json!(-320)),
        ("/quilt/view_rects/0/width", json!(0)),
        ("/quilt/view_rects/0/height", json!(0)),
    ];
    for (pointer, value) in &edits {
        let mut document = base.clone();
        *document
            .pointer_mut(pointer)
            .unwrap_or_else(|| panic!("no value at `{pointer}`")) = value.clone();
        assert!(
            !validator.is_valid(&document),
            "schema accepts `{pointer}` = {value}; the edit does not test what it means to"
        );
        assert!(
            parse(&document).is_err(),
            "the crate accepts `{pointer}` = {value}, which the schema rejects"
        );
    }
    // A 17-element matrix (an edit that is not a replacement).
    let mut document = base.clone();
    document["views"][0]["projection"]
        .as_array_mut()
        .expect("matrix")
        .push(json!(0.0));
    assert!(!validator.is_valid(&document));
    assert!(parse(&document).is_err());
}

#[test]
fn constraints_the_schema_cannot_express_are_enforced_by_the_crate() {
    // Section 9 of contracts/specs/ws-protocol.md: "the producer guarantees
    // them; a strict consumer checks them". Each edit keeps the document
    // valid against the schema.
    let validator = schema_validator();
    let base = valid_document();
    type Edit = fn(&mut Value);
    let edits: [(&str, Edit); 21] = [
        ("1. fewer views than view_count", |d| {
            d["views"].as_array_mut().expect("views").pop();
        }),
        ("1. more views than view_count", |d| {
            let mut extra = d["views"][4].clone();
            extra["index"] = json!(5);
            d["views"].as_array_mut().expect("views").push(extra);
        }),
        ("1. index is not the position", |d| {
            d["views"][2]["index"] = json!(3);
        }),
        ("1. views out of order", |d| {
            d["views"].as_array_mut().expect("views").swap(0, 1);
        }),
        ("2. too few zone edges", |d| {
            d["observer_zone_edges_rad"]
                .as_array_mut()
                .expect("edges")
                .remove(2);
        }),
        ("2. too many zone edges", |d| {
            let last = d["observer_zone_edges_rad"][5].clone();
            d["observer_zone_edges_rad"]
                .as_array_mut()
                .expect("edges")
                .push(last);
        }),
        ("2. decreasing zone edges", |d| {
            d["observer_zone_edges_rad"]
                .as_array_mut()
                .expect("edges")
                .swap(2, 3);
        }),
        ("2. zone edges do not start at -cone / 2", |d| {
            d["observer_zone_edges_rad"][0] = json!(-0.4);
        }),
        ("2. zone edges do not end at +cone / 2", |d| {
            d["observer_zone_edges_rad"][5] = json!(0.3);
        }),
        ("3. near not less than far", |d| {
            d["params"]["near_m"] = d["params"]["far_m"].clone();
        }),
        ("3. focal plane in front of the near plane", |d| {
            d["params"]["near_m"] = json!(2.0);
        }),
        ("3. focal plane behind the far plane", |d| {
            d["params"]["far_m"] = json!(0.5);
        }),
        ("4. quilt for another number of views", |d| {
            d["quilt"]["params"]["view_count"] = json!(4);
            d["quilt"]["view_rects"]
                .as_array_mut()
                .expect("rects")
                .pop();
        }),
        ("4. more views than cells", |d| {
            d["quilt"]["params"]["rows"] = json!(1);
        }),
        ("4. width not a multiple of columns", |d| {
            d["quilt"]["params"]["width_px"] = json!(961);
        }),
        ("4. height not a multiple of rows", |d| {
            d["quilt"]["params"]["height_px"] = json!(361);
        }),
        ("4. tile width is not width / columns", |d| {
            d["quilt"]["tile_width_px"] = json!(321);
        }),
        ("4. tile height is not height / rows", |d| {
            d["quilt"]["tile_height_px"] = json!(90);
        }),
        ("4. one rectangle per view", |d| {
            d["quilt"]["view_rects"]
                .as_array_mut()
                .expect("rects")
                .pop();
        }),
        ("4. rectangle of another size", |d| {
            d["quilt"]["view_rects"][1]["width"] = json!(160);
        }),
        ("5. rectangles of the other pixel origin", |d| {
            d["quilt"]["pixel_origin"] = json!("bottom_left");
        }),
    ];
    for (what, edit) in edits {
        let mut document = base.clone();
        edit(&mut document);
        assert_ne!(document, base, "{what}: the edit changed nothing");
        let errors = schema_errors(&validator, &document);
        assert!(
            errors.is_empty(),
            "{what}: expected to be schema-valid: {errors:#?}"
        );
        assert!(parse(&document).is_err(), "{what}: accepted by the crate");
    }
    // The zero quaternion is excluded by the contract's prose only.
    let mut document = base.clone();
    document["params"]["center_pose"]["orientation"] = json!([0.0, 0.0, 0.0, 0.0]);
    assert!(validator.is_valid(&document));
    assert!(parse(&document).is_err());
}

#[test]
fn integers_written_as_floats_are_rejected_although_the_schema_accepts_them() {
    // Documented deviation: JSON Schema counts 1.0 as an integer; the typed
    // model does not. Nothing in this project writes integers that way.
    let validator = schema_validator();
    for pointer in [
        "/format_version",
        "/params/view_count",
        "/views/0/index",
        "/quilt/tile_width_px",
    ] {
        let mut document = valid_document();
        let slot = document.pointer_mut(pointer).expect("value");
        *slot = json!(slot.as_u64().expect("integer") as f64);
        assert!(validator.is_valid(&document), "`{pointer}`");
        assert!(parse(&document).is_err(), "`{pointer}`");
    }
}

#[test]
fn decimals_are_judged_after_rounding_to_f32() {
    // Documented deviation: the typed model stores f32, so a decimal within
    // half an f32 step of a bound is judged by the f32 it rounds to, in
    // either direction. The crate itself never writes such decimals.
    let validator = schema_validator();

    // 1000000.01 is above the contract's bound, but the nearest f32 is
    // exactly 1000000 (the f32 step there is 0.0625).
    let mut document = valid_document();
    document["focal_plane_center"][0] = json!(1_000_000.01);
    assert!(!validator.is_valid(&document));
    let parsed = parse(&document).expect("judged as 1000000");
    assert_eq!(parsed.focal_plane_center.x, MAX_COORDINATE_M);
    // What the crate writes back is inside the bound again.
    assert!(validator.is_valid(&wire(&parsed)));
    // One f32 step further out is rejected by both.
    document["focal_plane_center"][0] = json!(1_000_000.062_5);
    assert!(!validator.is_valid(&document));
    assert!(parse(&document).is_err());

    // 3.14159265 is below the contract's bound 3.1415927, but the nearest
    // f32 is the f32 value of pi, which is not a valid cone.
    let mut document = valid_document();
    // (Parsed from text: the decimal is deliberately not the constant.)
    document["params"]["view_cone_rad"] =
        serde_json::from_str("3.14159265").expect("a JSON number");
    assert!(validator.is_valid(&document));
    let error = parse(&document)
        .expect_err("judged as the f32 pi")
        .to_string();
    assert!(error.contains("view_cone_rad"), "{error}");
}
