//! Prints the JSON description of a small view set (two views, 2x1 quilt).
//!
//! Run with `cargo run -p starkpel-lightfield --example view_set_json`.
//! The values are illustrative; they do not describe any particular display.

use glam::Vec3;
use starkpel_lightfield::{
    ClipDepthRange, PixelOrigin, QuiltLayout, QuiltOrder, QuiltParams, RigPose, ViewPlacement,
    ViewRig, ViewRigParams, ViewSpacing,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Rig one metre in front of the origin, looking at it along -Z.
    let eye = Vec3::new(0.0, 0.0, 1.0);
    let target = Vec3::ZERO;
    let rig = ViewRig::new(ViewRigParams {
        view_count: 2,
        view_cone_rad: 0.5,
        focal_distance_m: (target - eye).length(),
        vertical_fov_rad: 0.5,
        aspect_ratio: 1.5,
        near_m: 0.5,
        far_m: 2.0,
        center_pose: RigPose::look_at(eye, target, Vec3::Y)?,
        spacing: ViewSpacing::EqualAngle,
        placement: ViewPlacement::EdgeAligned,
    })?;
    let quilt = QuiltLayout::new(QuiltParams {
        columns: 2,
        rows: 1,
        width_px: 1200,
        height_px: 400,
        view_count: 2,
        order: QuiltOrder::BottomLeft,
    })?;
    let description = rig
        .describe(ClipDepthRange::ZeroToOne)
        .with_quilt(&quilt, PixelOrigin::TopLeft)?;
    println!("{}", serde_json::to_string_pretty(&description)?);
    Ok(())
}
