//! The deformable tissue behind the engine: how it is built from the case's simulation region
//! ([`TissueFactory`]), and the proximity query the gesture engine uses to snap points.

use glam::Vec3;
use starkpel_core::common::Quality;
use starkpel_core::manifest::Material as ManifestMaterial;
use starkpel_gesture::{ProximityQuery, SurfaceHit};
use starkpel_scene::{ModelTransform, SimRegionData};
use starkpel_sim::{Material, SimConfig, TetMesh, TissueModel, XpbdTissue};

use crate::config::SimSettingsConfig;
use crate::supervisor::to_sim_quality;

/// A tissue model the engine can own.
pub type BoxedTissue = Box<dyn TissueModel + Send>;

/// Builds the tissue model of a case. The engine uses [`XpbdFactory`] unless told otherwise;
/// tests inject models with scripted behaviour (for example, a divergence).
pub trait TissueFactory: Send + Sync {
    /// Builds the model for a region at a quality. The rest configuration is the region's
    /// nodes; the region's fixed nodes are fixed.
    ///
    /// # Errors
    /// A description of why the region cannot be simulated.
    fn build(
        &self,
        region: &SimRegionData,
        material: &ManifestMaterial,
        settings: &SimSettingsConfig,
        tick_rate_hz: u32,
        quality: Quality,
    ) -> Result<BoxedTissue, String>;
}

/// The XPBD model of `starkpel-sim`.
#[derive(Debug, Clone, Copy, Default)]
pub struct XpbdFactory;

impl TissueFactory for XpbdFactory {
    fn build(
        &self,
        region: &SimRegionData,
        material: &ManifestMaterial,
        settings: &SimSettingsConfig,
        tick_rate_hz: u32,
        quality: Quality,
    ) -> Result<BoxedTissue, String> {
        let mesh = TetMesh::new(region.nodes().to_vec(), region.tetrahedra().to_vec())
            .map_err(|e| format!("simulation mesh: {e}"))?;
        #[allow(clippy::cast_possible_truncation)] // manifest values are validated and small
        let material = Material {
            density: material.density_kg_m3 as f32,
            distance_compliance: material.distance_compliance as f32,
            volume_compliance: material.volume_compliance as f32,
            damping: settings.damping_per_s,
        };
        #[allow(clippy::cast_precision_loss)] // tick rates are small integers
        let config = SimConfig {
            dt: 1.0 / tick_rate_hz.max(1) as f32,
            substeps: to_sim_quality(quality).substeps(),
            gravity: Vec3::from_array(settings.gravity),
            grab_compliance: settings.grab_compliance,
            stretch_limit: settings.stretch_limit,
        };
        let mut tissue =
            XpbdTissue::new(&mesh, material, config).map_err(|e| format!("simulation: {e}"))?;
        tissue
            .fix_nodes(region.fixed_nodes())
            .map_err(|e| format!("fixed nodes: {e}"))?;
        Ok(Box::new(tissue))
    }
}

/// Closest point on the tissue surface, in the **table** frame (the gesture engine works in
/// the table frame; the tissue lives in the case frame).
pub struct TissueProximity<'a> {
    /// The tissue.
    pub tissue: &'a dyn TissueModel,
    /// Case → table transform in force.
    pub transform: &'a ModelTransform,
}

impl ProximityQuery for TissueProximity<'_> {
    fn closest_point(&self, p: Vec3) -> Option<SurfaceHit> {
        if !p.is_finite() {
            return None;
        }
        let local = self.transform.table_to_case(p);
        let hit = self.tissue.distance_to_surface(local)?;
        let point = self.transform.case_to_table(hit.point);
        let distance_m = point.distance(p);
        (point.is_finite() && distance_m.is_finite()).then_some(SurfaceHit { point, distance_m })
    }
}
