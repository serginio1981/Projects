//! Material and solver configuration.
//!
//! Every default value in this module is a provisional placeholder chosen so that the test
//! meshes behave reasonably. None of them is a validated biomechanical parameter.

use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::error::SimError;

/// Simulation quality level. It only selects the number of substeps per step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    /// 4 substeps per step.
    Low,
    /// 8 substeps per step.
    #[default]
    Medium,
    /// 16 substeps per step.
    High,
}

impl Quality {
    /// All levels, from cheapest to most expensive.
    pub const ALL: [Quality; 3] = [Quality::Low, Quality::Medium, Quality::High];

    /// Number of substeps per step selected by this level (provisional design values).
    pub const fn substeps(self) -> u32 {
        match self {
            Quality::Low => 4,
            Quality::Medium => 8,
            Quality::High => 16,
        }
    }
}

/// Homogeneous, isotropic material of the XPBD tissue model.
///
/// The two compliances are expressed per unit of size so that refining the mesh does not
/// change the stiffness by orders of magnitude:
///
/// - each edge constraint `C = |x_i - x_j| - L0` gets the XPBD compliance
///   `distance_compliance / L0` (m/N);
/// - each volume constraint `C = V - V0` gets the XPBD compliance
///   `volume_compliance * V0` (m^5/N), so `volume_compliance` is the inverse of a bulk modulus.
///
/// A compliance of zero makes the constraint rigid; `f32::INFINITY` disables it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Material {
    /// Mass density in kg/m^3. Must be finite and positive.
    pub density: f32,
    /// Edge compliance normalised by rest length, in 1/Pa. Must be `>= 0`.
    pub distance_compliance: f32,
    /// Inverse bulk modulus of the per-tetrahedron volume constraint, in 1/Pa. Must be `>= 0`.
    pub volume_compliance: f32,
    /// Velocity damping rate in 1/s: each substep of length `h` scales velocities by
    /// `max(0, 1 - damping * h)`. Must be finite and `>= 0`.
    pub damping: f32,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            density: 1000.0,
            distance_compliance: 1.0e-4,
            volume_compliance: 1.0e-5,
            damping: 2.0,
        }
    }
}

impl Material {
    /// Checks the documented ranges.
    pub fn validate(&self) -> Result<(), SimError> {
        if !self.density.is_finite() || self.density <= 0.0 {
            return Err(SimError::InvalidParameter("density must be finite and positive"));
        }
        if self.distance_compliance.is_nan() || self.distance_compliance < 0.0 {
            return Err(SimError::InvalidParameter("distance_compliance must be >= 0"));
        }
        if self.volume_compliance.is_nan() || self.volume_compliance < 0.0 {
            return Err(SimError::InvalidParameter("volume_compliance must be >= 0"));
        }
        if !self.damping.is_finite() || self.damping < 0.0 {
            return Err(SimError::InvalidParameter("damping must be finite and >= 0"));
        }
        Ok(())
    }
}

/// Solver configuration.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SimConfig {
    /// Fixed step length in seconds (default 1/120 s).
    pub dt: f32,
    /// Substeps per step; each substep runs one pass over all constraints.
    pub substeps: u32,
    /// Gravity in m/s^2 (default zero: the reference scenario has no preferred direction).
    pub gravity: Vec3,
    /// XPBD compliance, in m/N, of the attachment that pulls a grabbed node with weight 1
    /// towards its target. A node with weight `w` uses `grab_compliance / w`.
    pub grab_compliance: f32,
    /// Edge stretch ratio `L / L0` above which a step reports an over-stretch warning.
    /// Tearing is not modelled; the limit only raises the flag.
    pub stretch_limit: f32,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            dt: 1.0 / 120.0,
            substeps: Quality::Medium.substeps(),
            gravity: Vec3::ZERO,
            grab_compliance: 1.0e-3,
            stretch_limit: 1.5,
        }
    }
}

impl SimConfig {
    /// Largest accepted number of substeps per step.
    pub const MAX_SUBSTEPS: u32 = 4096;

    /// Returns the configuration with the substep count of `quality`.
    pub fn with_quality(mut self, quality: Quality) -> Self {
        self.substeps = quality.substeps();
        self
    }

    /// Checks the documented ranges.
    pub fn validate(&self) -> Result<(), SimError> {
        if !self.dt.is_finite() || self.dt <= 0.0 {
            return Err(SimError::InvalidParameter("dt must be finite and positive"));
        }
        if self.substeps == 0 || self.substeps > Self::MAX_SUBSTEPS {
            return Err(SimError::InvalidParameter("substeps must be in 1..=4096"));
        }
        if !self.gravity.is_finite() {
            return Err(SimError::InvalidParameter("gravity must be finite"));
        }
        if self.grab_compliance.is_nan() || self.grab_compliance < 0.0 {
            return Err(SimError::InvalidParameter("grab_compliance must be >= 0"));
        }
        if self.stretch_limit.is_nan() || self.stretch_limit < 1.0 {
            return Err(SimError::InvalidParameter("stretch_limit must be >= 1"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_match_the_documented_values() {
        let config = SimConfig::default();
        assert!(config.validate().is_ok());
        assert_eq!(config.dt, 1.0 / 120.0);
        assert_eq!(config.gravity, Vec3::ZERO);
        assert_eq!(config.substeps, 8);
        assert!(Material::default().validate().is_ok());
    }

    #[test]
    fn quality_sets_substeps_monotonically() {
        let counts: Vec<u32> = Quality::ALL.iter().map(|q| q.substeps()).collect();
        assert_eq!(counts, vec![4, 8, 16]);
        for q in Quality::ALL {
            assert_eq!(SimConfig::default().with_quality(q).substeps, q.substeps());
        }
    }

    #[test]
    fn quality_serializes_as_lowercase_strings() {
        assert_eq!(serde_json::to_string(&Quality::Low).unwrap(), "\"low\"");
        assert_eq!(serde_json::to_string(&Quality::Medium).unwrap(), "\"medium\"");
        assert_eq!(serde_json::from_str::<Quality>("\"high\"").unwrap(), Quality::High);
        assert!(serde_json::from_str::<Quality>("\"ultra\"").is_err());
    }

    #[test]
    fn validation_rejects_out_of_range_values() {
        let ok = Material::default();
        assert!(Material { density: 0.0, ..ok }.validate().is_err());
        assert!(Material { density: f32::NAN, ..ok }.validate().is_err());
        assert!(Material { distance_compliance: -1.0, ..ok }.validate().is_err());
        assert!(Material { volume_compliance: f32::NAN, ..ok }.validate().is_err());
        assert!(Material { damping: f32::INFINITY, ..ok }.validate().is_err());
        // Infinite compliance is the documented way of disabling a constraint.
        assert!(Material { volume_compliance: f32::INFINITY, ..ok }.validate().is_ok());

        let ok = SimConfig::default();
        assert!(SimConfig { dt: 0.0, ..ok }.validate().is_err());
        assert!(SimConfig { substeps: 0, ..ok }.validate().is_err());
        assert!(SimConfig { substeps: 5000, ..ok }.validate().is_err());
        assert!(SimConfig { gravity: Vec3::new(0.0, f32::NAN, 0.0), ..ok }.validate().is_err());
        assert!(SimConfig { grab_compliance: -0.1, ..ok }.validate().is_err());
        assert!(SimConfig { stretch_limit: 0.9, ..ok }.validate().is_err());
    }
}
