//! Case bundle manifest, de-identification attestation and procedure template
//! (`specs/case-bundle.md`).
//!
//! The types mirror `case-manifest.schema.json`, `deid-attestation.schema.json` and
//! `procedure-template.schema.json`. [`Validate`] covers what the schemas express;
//! [`CaseManifest::check_cross_constraints`] covers the cross constraints of the manifest
//! alone (section 7, group A). Reading files, verifying the signature and checking the
//! content of the blobs (group B) is the job of whoever loads the bundle.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::common::{
    check_case_version, AnnotationKind, MeasurementKind, Mode, Tool, Transform, Vec3,
};
use crate::crypto::Sha256Hex;
use crate::error::{check, ContractError, Validate};
use crate::ids::{CanonicalUuid, CaseId, KeyId, Semver, Slug};
use crate::mqtt::CaseSyncError;
use crate::serde_util::{narrow, nullable, ConstBool, ConstU32};
use crate::strict_json;
use crate::time::Timestamp;

/// Largest phase index a manifest can name (`phase_count` is at most 65535).
pub const MAX_PHASE_INDEX: u16 = 65_534;

// ---------------------------------------------------------------------------------------------
// De-identification attestation
// ---------------------------------------------------------------------------------------------

const_string! {
    /// The only burned-in annotation check of version 1: the declared DICOM attribute.
    pub struct DeclaredAttributeOnly = "declared_attribute_only";
}

/// Tool that performed the de-identification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeidTool {
    /// Tool name, 1..=64 characters.
    pub name: String,
    /// Tool version.
    pub version: Semver,
}

/// Rule set applied. It is never a validated profile in this prototype.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeidProfile {
    /// Rule set name, 1..=64 characters.
    pub name: String,
    /// Rule set version, 1..=32 characters.
    pub version: String,
    /// Always `false`: the rule set is a declared subset, not a validated implementation.
    pub validated: ConstBool<false>,
}

/// What went into the de-identification step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeidInput {
    /// Series processed, 1..=100000.
    pub series_count: u32,
    /// Instances processed, 1..=10000000.
    pub instance_count: u32,
}

/// Counts of what the step did. No attribute values, only counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeidActions {
    /// Attributes removed.
    pub attributes_removed: u64,
    /// Attributes replaced.
    pub attributes_replaced: u64,
    /// Unique identifiers remapped.
    pub uids_remapped: u64,
    /// Whether private attributes were removed.
    pub private_attributes_removed: bool,
    /// Whether dates were shifted.
    pub dates_shifted: bool,
}

/// How burned-in annotations were looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BurnedInAnnotations {
    /// Only the declared attribute is checked; pixels are not analysed.
    pub check: DeclaredAttributeOnly,
    /// Instances rejected because they declared burned-in annotations.
    pub instances_rejected: u64,
}

/// De-identification attestation (`deid-attestation.schema.json`).
///
/// It states that the source study went through the de-identification step of the pipeline
/// inside the institution. It does not guarantee anonymity and carries no patient data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeidAttestation {
    /// Format version of the attestation.
    pub attestation_format: ConstU32<1>,
    /// Identifier of the attestation.
    pub attestation_id: CanonicalUuid,
    /// When the step ran.
    pub performed_at: Timestamp,
    /// Always `true`: the step runs inside the institution.
    pub performed_on_premises: ConstBool<true>,
    /// Tool used.
    pub tool: DeidTool,
    /// Rule set applied.
    pub profile: DeidProfile,
    /// What was processed.
    pub input: DeidInput,
    /// What was done.
    pub actions: DeidActions,
    /// Burned-in annotation check.
    pub burned_in_annotations: BurnedInAnnotations,
    /// SHA-256 of the detailed report, which stays in the institution.
    pub report_sha256: Sha256Hex,
    /// Known limitations, 1..=32 texts of 1..=300 characters.
    pub limitations: Vec<String>,
}

impl Validate for DeidAttestation {
    fn validate(&self) -> Result<(), ContractError> {
        check::str_len("tool.name", &self.tool.name, 1, 64)?;
        check::str_len("profile.name", &self.profile.name, 1, 64)?;
        check::str_len("profile.version", &self.profile.version, 1, 32)?;
        check::int_range(
            "input.series_count",
            u64::from(self.input.series_count),
            1,
            100_000,
        )?;
        check::int_range(
            "input.instance_count",
            u64::from(self.input.instance_count),
            1,
            10_000_000,
        )?;
        check::u53(
            "actions.attributes_removed",
            self.actions.attributes_removed,
        )?;
        check::u53(
            "actions.attributes_replaced",
            self.actions.attributes_replaced,
        )?;
        check::u53("actions.uids_remapped", self.actions.uids_remapped)?;
        check::u53(
            "burned_in_annotations.instances_rejected",
            self.burned_in_annotations.instances_rejected,
        )?;
        check::min_items("limitations", self.limitations.len(), 1)?;
        check::max_items("limitations", self.limitations.len(), 32)?;
        for (i, text) in self.limitations.iter().enumerate() {
            check::str_len(&format!("limitations[{i}]"), text, 1, 300)?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Procedure template
// ---------------------------------------------------------------------------------------------

/// Rehearsal settings of a template.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RehearsalSettings {
    /// Whether the template allows rehearsal at all.
    pub allowed: bool,
    /// Phase recommended for rehearsal; equal to `sim_region.rest_phase_index` when the case
    /// has a simulation region.
    pub recommended_phase_index: u16,
    /// Scale applied to hand motion, 0.05..=1.
    pub motion_scale: f64,
}

/// A named view of the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateView {
    /// Identifier, unique among the views.
    pub id: Slug,
    /// Text shown to the user, 1..=80 characters.
    pub label: String,
    /// Model transform of the view.
    pub model_transform: Transform,
}

/// A suggested step of the procedure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateStep {
    /// Identifier, unique among the steps.
    pub id: Slug,
    /// Title, 1..=120 characters.
    pub title: String,
    /// Mode the step is done in.
    pub mode: Mode,
    /// Tool the step uses; one of `tools_enabled`.
    pub tool: Tool,
    /// Instructions, 1..=500 characters.
    pub instructions: String,
}

/// A measurement the template asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeasurementDefinition {
    /// Identifier, unique among the definitions.
    pub id: Slug,
    /// Text shown to the user, 1..=80 characters.
    pub label: String,
    /// Kind of measurement.
    pub kind: MeasurementKind,
    /// Landmark measured against; present exactly when `kind` is `distance_to_landmark`.
    #[serde(deserialize_with = "nullable")]
    pub landmark_id: Option<Slug>,
    /// Whether the plan form requires it.
    pub required_for_plan: bool,
}

/// A term of the annotation vocabulary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnnotationTerm {
    /// Identifier, unique among the terms.
    pub id: Slug,
    /// Text shown to the user, 1..=80 characters.
    pub label: String,
    /// Kind of annotation.
    pub kind: AnnotationKind,
}

/// An approach offered by the plan form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanApproach {
    /// Identifier, unique among the approaches.
    pub id: Slug,
    /// Text shown to the user, 1..=80 characters.
    pub label: String,
}

/// Thresholds that trigger warnings. They are triggers, not clinical recommendations.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WarningThresholds {
    /// Residual wall thickness below which a warning is raised, millimetres, in (0, 1000].
    #[serde(deserialize_with = "nullable")]
    pub min_residual_thickness_mm: Option<f64>,
    /// Whether the thresholds are demonstration values without clinical meaning.
    pub demo_values: bool,
}

/// Procedure template (`procedure-template.schema.json`): data, not code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcedureTemplate {
    /// Format version of the template.
    pub template_format: ConstU32<1>,
    /// Identifier of the template.
    pub template_id: Slug,
    /// Version of the template, 1..=2^31-1.
    pub template_version: u32,
    /// Title, 1..=200 characters.
    pub title: String,
    /// Always `false`: the clinical content of a template is not validated.
    pub clinically_validated: ConstBool<false>,
    /// Tools the template enables; unique, and `navigate` is always among them.
    pub tools_enabled: Vec<Tool>,
    /// Rehearsal settings.
    pub rehearsal: RehearsalSettings,
    /// Named views (at most 32).
    pub views: Vec<TemplateView>,
    /// View shown first, if any; names one of `views`.
    #[serde(deserialize_with = "nullable")]
    pub default_view: Option<Slug>,
    /// Suggested steps (at most 64).
    pub steps: Vec<TemplateStep>,
    /// Measurements asked for (at most 64).
    pub measurement_definitions: Vec<MeasurementDefinition>,
    /// Annotation vocabulary (at most 128).
    pub annotation_vocabulary: Vec<AnnotationTerm>,
    /// Approaches of the plan form (at most 32).
    pub plan_approaches: Vec<PlanApproach>,
    /// Warning thresholds.
    pub warning_thresholds: WarningThresholds,
}

fn check_label(path: &str, label: &str, max: usize) -> Result<(), ContractError> {
    check::str_len(path, label, 1, max)
}

fn unique_ids<'a>(
    path: &str,
    ids: impl Iterator<Item = &'a Slug>,
) -> Result<BTreeSet<&'a str>, ContractError> {
    let mut seen = BTreeSet::new();
    for (i, id) in ids.enumerate() {
        if !seen.insert(id.as_str()) {
            return Err(ContractError::new(
                format!("{path}[{i}].id"),
                format!("identifier `{id}` is repeated"),
            ));
        }
    }
    Ok(seen)
}

impl ProcedureTemplate {
    /// The transform of the default view, or the contract default when the template defines
    /// none (or names a view that does not exist).
    #[must_use]
    pub fn default_model_transform(&self) -> Transform {
        self.default_view
            .as_ref()
            .and_then(|id| self.views.iter().find(|view| view.id == *id))
            .map_or(Transform::DEFAULT_MODEL, |view| view.model_transform)
    }

    /// Whether a tool is enabled by the template.
    #[must_use]
    pub fn enables(&self, tool: Tool) -> bool {
        self.tools_enabled.contains(&tool)
    }

    /// Cross constraints of the template alone (`specs/case-bundle.md`, section 7, group A,
    /// items 6, 10, 11 and 12): unique identifiers per list, `default_view` names a view,
    /// `landmark_id` present exactly for `distance_to_landmark`, step tools enabled.
    ///
    /// Whether a `landmark_id` names an existing landmark needs the manifest:
    /// see [`CaseManifest::check_cross_constraints`].
    pub fn check_cross_constraints(&self) -> Result<(), ContractError> {
        let views = unique_ids("views", self.views.iter().map(|v| &v.id))?;
        unique_ids("steps", self.steps.iter().map(|s| &s.id))?;
        unique_ids(
            "measurement_definitions",
            self.measurement_definitions.iter().map(|m| &m.id),
        )?;
        unique_ids(
            "annotation_vocabulary",
            self.annotation_vocabulary.iter().map(|a| &a.id),
        )?;
        unique_ids(
            "plan_approaches",
            self.plan_approaches.iter().map(|p| &p.id),
        )?;
        if let Some(view) = &self.default_view {
            check::ensure(
                views.contains(view.as_str()),
                "default_view",
                "must name one of `views`",
            )?;
        }
        for (i, definition) in self.measurement_definitions.iter().enumerate() {
            let needs_landmark = definition.kind == MeasurementKind::DistanceToLandmark;
            check::ensure(
                needs_landmark == definition.landmark_id.is_some(),
                &format!("measurement_definitions[{i}].landmark_id"),
                "must be present exactly when kind is `distance_to_landmark`",
            )?;
        }
        for (i, step) in self.steps.iter().enumerate() {
            check::ensure(
                self.enables(step.tool),
                &format!("steps[{i}].tool"),
                "must be one of `tools_enabled`",
            )?;
        }
        Ok(())
    }
}

impl Validate for ProcedureTemplate {
    fn validate(&self) -> Result<(), ContractError> {
        check::int_range(
            "template_version",
            u64::from(self.template_version),
            1,
            2_147_483_647,
        )?;
        check::str_len("title", &self.title, 1, 200)?;
        check::min_items("tools_enabled", self.tools_enabled.len(), 1)?;
        check::unique("tools_enabled", &self.tools_enabled)?;
        check::ensure(
            self.enables(Tool::Navigate),
            "tools_enabled",
            "must contain `navigate`",
        )?;
        check::int_range(
            "rehearsal.recommended_phase_index",
            u64::from(self.rehearsal.recommended_phase_index),
            0,
            u64::from(MAX_PHASE_INDEX),
        )?;
        check::num_range(
            "rehearsal.motion_scale",
            self.rehearsal.motion_scale,
            0.05,
            1.0,
        )?;
        check::max_items("views", self.views.len(), 32)?;
        for (i, view) in self.views.iter().enumerate() {
            check_label(&format!("views[{i}].label"), &view.label, 80)?;
            check::nested(
                &format!("views[{i}].model_transform"),
                &view.model_transform,
            )?;
        }
        check::max_items("steps", self.steps.len(), 64)?;
        for (i, step) in self.steps.iter().enumerate() {
            check_label(&format!("steps[{i}].title"), &step.title, 120)?;
            check_label(&format!("steps[{i}].instructions"), &step.instructions, 500)?;
        }
        check::max_items(
            "measurement_definitions",
            self.measurement_definitions.len(),
            64,
        )?;
        for (i, definition) in self.measurement_definitions.iter().enumerate() {
            check_label(
                &format!("measurement_definitions[{i}].label"),
                &definition.label,
                80,
            )?;
        }
        check::max_items(
            "annotation_vocabulary",
            self.annotation_vocabulary.len(),
            128,
        )?;
        for (i, term) in self.annotation_vocabulary.iter().enumerate() {
            check_label(
                &format!("annotation_vocabulary[{i}].label"),
                &term.label,
                80,
            )?;
        }
        check::max_items("plan_approaches", self.plan_approaches.len(), 32)?;
        for (i, approach) in self.plan_approaches.iter().enumerate() {
            check_label(&format!("plan_approaches[{i}].label"), &approach.label, 80)?;
        }
        if let Some(mm) = self.warning_thresholds.min_residual_thickness_mm {
            check::num_range_excl_min(
                "warning_thresholds.min_residual_thickness_mm",
                mm,
                0.0,
                1000.0,
            )?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Case manifest
// ---------------------------------------------------------------------------------------------

str_enum! {
    /// Where the case comes from.
    pub enum SourceKind {
        SyntheticPhantom => "synthetic_phantom",
        DeidentifiedStudy => "deidentified_study",
    }
}

/// Origin of the case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseSource {
    /// Synthetic phantom or de-identified study.
    pub kind: SourceKind,
    /// Program that built the bundle, 1..=64 characters.
    pub generator: String,
    /// Its version.
    pub generator_version: Semver,
}

const_string! {
    /// The only unit of length of a bundle: metres.
    pub struct Metres = "m";
}

/// A label for one phase of the cycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhaseLabel {
    /// Phase the label applies to; below `phase_count`.
    pub phase_index: u16,
    /// The label (`end_diastole`…).
    pub label: Slug,
}

/// The cycle of the 4D anatomy. Phases are equally spaced in time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cycle {
    /// Number of phases, 1..=65535. With one phase the case is static.
    pub phase_count: u16,
    /// Duration of the cycle in milliseconds, 1..=60000.
    pub cycle_duration_ms: u32,
    /// Labels of some phases (at most 64).
    pub phase_labels: Vec<PhaseLabel>,
}

/// Display properties of a surface.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceDisplay {
    /// Red, green and blue, each in 0..=1.
    pub color: [f64; 3],
    /// Opacity in 0..=1.
    pub opacity: f64,
}

/// A triangle surface of the anatomy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Surface {
    /// Identifier, unique among the surfaces.
    pub id: Slug,
    /// Text shown to the user, 1..=80 characters.
    pub label: String,
    /// Name of the blob with the positions: `f32`, shape `[phase_count, vertex_count, 3]`.
    pub positions: Slug,
    /// Name of the blob with the triangles: `u32`, shape `[triangle_count, 3]`.
    pub indices: Slug,
    /// Display properties.
    pub display: SurfaceDisplay,
}

const_string! {
    /// The only material model of version 1.
    pub struct XpbdIsotropic = "xpbd_isotropic";
}

/// Material of the simulation region. Its parameters are not validated against tissue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Material {
    /// Material model.
    pub model: XpbdIsotropic,
    /// Density in kg/m^3, in (0, 100000].
    pub density_kg_m3: f64,
    /// Compliance of the distance constraints, 0..=1.
    pub distance_compliance: f64,
    /// Compliance of the volume constraints, 0..=1.
    pub volume_compliance: f64,
    /// Always `false`: the parameters are not validated.
    pub validated: ConstBool<false>,
    /// Where the parameters come from, 1..=300 characters.
    pub note: String,
}

/// The tetrahedral mesh of the region that can be rehearsed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimRegion {
    /// Name of the blob with the nodes: `f32`, shape `[node_count, 3]`.
    pub nodes: Slug,
    /// Name of the blob with the tetrahedra: `u32`, shape `[tet_count, 4]`.
    pub tetrahedra: Slug,
    /// Name of the blob with the anchored nodes: `u32`, shape `[fixed_count]`.
    pub fixed_nodes: Slug,
    /// Phase the mesh corresponds to; below `phase_count`.
    pub rest_phase_index: u16,
    /// Surfaces the mesh replaces while rehearsing (unique, existing surfaces).
    pub replaces_surfaces: Vec<Slug>,
    /// Material.
    pub material: Material,
}

str_enum! {
    /// What a landmark is for.
    pub enum LandmarkRole {
        RiskStructure => "risk_structure",
        Reference => "reference",
    }
}

str_enum! {
    /// How a landmark is enforced.
    pub enum LandmarkKind {
        /// Entering its margin raises a warning.
        Advisory => "advisory",
        /// Besides, removing tissue inside its geometry raises a risk event.
        HardLimit => "hard_limit",
    }
}

str_enum! {
    /// Where a landmark comes from.
    pub enum LandmarkOrigin {
        Synthetic => "synthetic",
        Imaged => "imaged",
        Inferred => "inferred",
        Derived => "derived",
    }
}

/// Geometry of a landmark, in the case frame and in the rest phase.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum LandmarkGeometry {
    /// A point.
    Point {
        /// Position in metres.
        #[serde(deserialize_with = "narrow::vec3")]
        position: Vec3,
    },
    /// A polyline of 2..=4096 points.
    Polyline {
        /// The points, in metres.
        #[serde(deserialize_with = "narrow::vec3_list")]
        points: Vec<Vec3>,
        /// Whether the last point joins the first.
        closed: bool,
    },
    /// A solid sphere.
    Sphere {
        /// Centre in metres.
        #[serde(deserialize_with = "narrow::vec3")]
        center: Vec3,
        /// Radius in metres, in (0, 10].
        radius_m: f64,
    },
}

impl Validate for LandmarkGeometry {
    fn validate(&self) -> Result<(), ContractError> {
        match self {
            LandmarkGeometry::Point { position } => check::vec3("position", position),
            LandmarkGeometry::Polyline { points, .. } => {
                check::min_items("points", points.len(), 2)?;
                check::max_items("points", points.len(), 4096)?;
                for (i, point) in points.iter().enumerate() {
                    check::vec3(&format!("points[{i}]"), point)?;
                }
                Ok(())
            }
            LandmarkGeometry::Sphere { center, radius_m } => {
                check::vec3("center", center)?;
                check::num_range_excl_min("radius_m", *radius_m, 0.0, 10.0)
            }
        }
    }
}

/// A risk structure or a reference of the case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Landmark {
    /// Identifier, unique among the landmarks.
    pub id: Slug,
    /// Text shown to the user, 1..=80 characters.
    pub label: String,
    /// What it is for.
    pub role: LandmarkRole,
    /// How it is enforced. A `hard_limit` is always a sphere.
    pub kind: LandmarkKind,
    /// Its geometry.
    pub geometry: LandmarkGeometry,
    /// Margin of uncertainty in metres, 0..=1. It brings the warning forward; it does not
    /// enlarge a hard limit.
    pub uncertainty_margin_m: f64,
    /// Where it comes from.
    pub origin: LandmarkOrigin,
    /// Whether position and margin are demonstration values without clinical meaning.
    pub demo_value: bool,
}

impl Validate for Landmark {
    fn validate(&self) -> Result<(), ContractError> {
        check_label("label", &self.label, 80)?;
        check::nested("geometry", &self.geometry)?;
        check::num_range("uncertainty_margin_m", self.uncertainty_margin_m, 0.0, 1.0)?;
        check::ensure(
            self.kind != LandmarkKind::HardLimit
                || matches!(self.geometry, LandmarkGeometry::Sphere { .. }),
            "geometry.type",
            "a hard limit must be a sphere",
        )
    }
}

str_enum! {
    /// Element type of a blob: 4 bytes, little-endian.
    pub enum BlobDtype {
        /// IEEE-754 binary32.
        F32 => "f32",
        /// Unsigned 32-bit integer.
        U32 => "u32",
    }
}

/// Size in bytes of one element of a blob, whatever its type.
pub const BLOB_ELEMENT_BYTES: u64 = 4;

/// One binary array of the bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Blob {
    /// Path inside the bundle: `blobs/<name>.bin`.
    pub path: String,
    /// Element type.
    pub dtype: BlobDtype,
    /// Shape, 1 to 3 dimensions, in C order.
    pub shape: Vec<u32>,
    /// Exact size of the file: 4 x the product of `shape`.
    pub byte_length: u64,
    /// SHA-256 of the file.
    pub sha256: Sha256Hex,
}

impl Blob {
    /// The path the contract requires for the blob called `name`.
    #[must_use]
    pub fn path_for(name: &Slug) -> String {
        format!("blobs/{name}.bin")
    }

    /// Number of elements: the product of `shape`. `None` if it does not fit in 64 bits.
    #[must_use]
    pub fn element_count(&self) -> Option<u64> {
        self.shape
            .iter()
            .try_fold(1u64, |product, &d| product.checked_mul(u64::from(d)))
    }

    /// The size `shape` implies: 4 x the number of elements. `None` on overflow.
    #[must_use]
    pub fn expected_byte_length(&self) -> Option<u64> {
        self.element_count()?.checked_mul(BLOB_ELEMENT_BYTES)
    }
}

impl Validate for Blob {
    fn validate(&self) -> Result<(), ContractError> {
        let name = self
            .path
            .strip_prefix("blobs/")
            .and_then(|rest| rest.strip_suffix(".bin"));
        check::ensure(
            name.is_some_and(check::slug),
            "path",
            "must be `blobs/<name>.bin` with a lower-case name",
        )?;
        check::min_items("shape", self.shape.len(), 1)?;
        check::max_items("shape", self.shape.len(), 3)?;
        check::u53("byte_length", self.byte_length)
    }
}

const_string! {
    /// The only signature algorithm of version 1.
    pub struct Ed25519 = "ed25519";
}

/// Which key signs `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signing {
    /// Key in the verifier's trust store.
    pub key_id: KeyId,
    /// Signature algorithm.
    pub algorithm: Ed25519,
}

/// The anatomy of a case: its cycle and its surfaces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Anatomy {
    /// The cycle.
    pub cycle: Cycle,
    /// Surfaces, 1..=64.
    pub surfaces: Vec<Surface>,
}

/// `manifest.json` of a case bundle (`case-manifest.schema.json`).
///
/// The manifest is signed before the clinical approval of the model, so it carries neither
/// the approval nor a withdrawal: those travel in the rehearsal ticket and in the desired
/// state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseManifest {
    /// Format version of the bundle.
    pub bundle_format: ConstU32<1>,
    /// Identifier of the case.
    pub case_id: CaseId,
    /// Version of the case, 1..=2^31-1.
    pub case_version: u32,
    /// Title, 1..=200 characters, without patient identifiers.
    pub title: String,
    /// When the bundle was built.
    pub created_at: Timestamp,
    /// `true` exactly when the source is a synthetic phantom.
    pub synthetic: bool,
    /// Origin of the case.
    pub source: CaseSource,
    /// Present exactly when the source is a de-identified study.
    #[serde(deserialize_with = "nullable")]
    pub deid_attestation: Option<DeidAttestation>,
    /// Unit of every position: metres.
    pub units: Metres,
    /// Cycle and surfaces.
    pub anatomy: Anatomy,
    /// Mesh of the region that can be rehearsed; `None` if the case can only be viewed.
    #[serde(deserialize_with = "nullable")]
    pub sim_region: Option<SimRegion>,
    /// Risk structures and references (at most 256).
    pub landmarks: Vec<Landmark>,
    /// Procedure template.
    pub procedure_template: ProcedureTemplate,
    /// Binary arrays by name, 2..=256 entries.
    pub blobs: BTreeMap<Slug, Blob>,
    /// Signing key and algorithm.
    pub signing: Signing,
}

impl Validate for CaseManifest {
    fn validate(&self) -> Result<(), ContractError> {
        check_case_version("case_version", self.case_version)?;
        check::str_len("title", &self.title, 1, 200)?;
        check::str_len("source.generator", &self.source.generator, 1, 64)?;
        let is_phantom = self.source.kind == SourceKind::SyntheticPhantom;
        check::ensure(
            self.synthetic == is_phantom,
            "synthetic",
            "must be true exactly when source.kind is `synthetic_phantom`",
        )?;
        check::ensure(
            self.deid_attestation.is_none() == is_phantom,
            "deid_attestation",
            "must be null for a synthetic phantom and present for a de-identified study",
        )?;
        check::nested("deid_attestation", &self.deid_attestation)?;

        let cycle = &self.anatomy.cycle;
        check::int_range(
            "anatomy.cycle.phase_count",
            u64::from(cycle.phase_count),
            1,
            65_535,
        )?;
        check::int_range(
            "anatomy.cycle.cycle_duration_ms",
            u64::from(cycle.cycle_duration_ms),
            1,
            60_000,
        )?;
        check::max_items("anatomy.cycle.phase_labels", cycle.phase_labels.len(), 64)?;
        for (i, label) in cycle.phase_labels.iter().enumerate() {
            check::int_range(
                &format!("anatomy.cycle.phase_labels[{i}].phase_index"),
                u64::from(label.phase_index),
                0,
                u64::from(MAX_PHASE_INDEX),
            )?;
        }
        check::min_items("anatomy.surfaces", self.anatomy.surfaces.len(), 1)?;
        check::max_items("anatomy.surfaces", self.anatomy.surfaces.len(), 64)?;
        for (i, surface) in self.anatomy.surfaces.iter().enumerate() {
            let path = format!("anatomy.surfaces[{i}]");
            check_label(&format!("{path}.label"), &surface.label, 80)?;
            for c in surface.display.color {
                check::unit(&format!("{path}.display.color"), c)?;
            }
            check::unit(&format!("{path}.display.opacity"), surface.display.opacity)?;
        }

        if let Some(region) = &self.sim_region {
            check::int_range(
                "sim_region.rest_phase_index",
                u64::from(region.rest_phase_index),
                0,
                u64::from(MAX_PHASE_INDEX),
            )?;
            check::max_items(
                "sim_region.replaces_surfaces",
                region.replaces_surfaces.len(),
                64,
            )?;
            check::unique("sim_region.replaces_surfaces", &region.replaces_surfaces)?;
            let material = &region.material;
            check::num_range_excl_min(
                "sim_region.material.density_kg_m3",
                material.density_kg_m3,
                0.0,
                100_000.0,
            )?;
            check::unit(
                "sim_region.material.distance_compliance",
                material.distance_compliance,
            )?;
            check::unit(
                "sim_region.material.volume_compliance",
                material.volume_compliance,
            )?;
            check::str_len("sim_region.material.note", &material.note, 1, 300)?;
        }

        check::max_items("landmarks", self.landmarks.len(), 256)?;
        check::each("landmarks", &self.landmarks)?;
        check::nested("procedure_template", &self.procedure_template)?;
        check::min_items("blobs", self.blobs.len(), 2)?;
        check::max_items("blobs", self.blobs.len(), 256)?;
        for (name, blob) in &self.blobs {
            blob.validate()
                .map_err(|e| e.at(&format!("blobs.{name}")))?;
        }
        Ok(())
    }
}

/// How a manifest refers to a blob: what the blob must look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BlobUse {
    dtype: BlobDtype,
    dims: usize,
    /// Required last dimension, if any.
    last: Option<u32>,
    /// Required first dimension, if any.
    first: Option<u32>,
}

impl CaseManifest {
    /// Whether the case can be rehearsed (it has a simulation region).
    #[must_use]
    pub fn is_rehearsable(&self) -> bool {
        self.sim_region.is_some()
    }

    /// Looks a landmark up by identifier.
    #[must_use]
    pub fn landmark(&self, id: &str) -> Option<&Landmark> {
        self.landmarks
            .iter()
            .find(|landmark| landmark.id.as_str() == id)
    }

    /// Looks a surface up by identifier.
    #[must_use]
    pub fn surface(&self, id: &str) -> Option<&Surface> {
        self.anatomy
            .surfaces
            .iter()
            .find(|surface| surface.id.as_str() == id)
    }

    fn check_blob(&self, path: &str, name: &Slug, expected: BlobUse) -> Result<(), ContractError> {
        let Some(blob) = self.blobs.get(name) else {
            return check::fail(path, format!("blob `{name}` is not listed in `blobs`"));
        };
        let at = format!("blobs.{name}");
        if blob.dtype != expected.dtype {
            return check::fail(
                &format!("{at}.dtype"),
                format!("`{path}` needs a blob of type {}", expected.dtype),
            );
        }
        let shape_ok = blob.shape.len() == expected.dims
            && expected.last.is_none_or(|d| blob.shape.last() == Some(&d))
            && expected
                .first
                .is_none_or(|d| blob.shape.first() == Some(&d));
        if !shape_ok {
            return check::fail(
                &format!("{at}.shape"),
                format!("`{path}` needs another shape (see the blob table of the contract)"),
            );
        }
        Ok(())
    }

    /// Cross constraints of the manifest alone (`specs/case-bundle.md`, section 7, group A).
    ///
    /// Call it after [`Validate::validate`]; a failure of either is `manifest_invalid`. The
    /// constraints on the content of the blobs (group B) need the files and are not checked
    /// here.
    pub fn check_cross_constraints(&self) -> Result<(), ContractError> {
        let cycle = &self.anatomy.cycle;
        let phase_count = u32::from(cycle.phase_count);

        // 6. Unique identifiers.
        let surfaces = unique_ids(
            "anatomy.surfaces",
            self.anatomy.surfaces.iter().map(|s| &s.id),
        )?;
        let landmarks = unique_ids("landmarks", self.landmarks.iter().map(|l| &l.id))?;

        // 1 and 4. Every reference names a listed blob of the right type and shape.
        let mut referenced = BTreeSet::new();
        for (i, surface) in self.anatomy.surfaces.iter().enumerate() {
            let path = format!("anatomy.surfaces[{i}]");
            self.check_blob(
                &format!("{path}.positions"),
                &surface.positions,
                BlobUse {
                    dtype: BlobDtype::F32,
                    dims: 3,
                    last: Some(3),
                    first: Some(phase_count),
                },
            )?;
            self.check_blob(
                &format!("{path}.indices"),
                &surface.indices,
                BlobUse {
                    dtype: BlobDtype::U32,
                    dims: 2,
                    last: Some(3),
                    first: None,
                },
            )?;
            referenced.insert(&surface.positions);
            referenced.insert(&surface.indices);
        }
        if let Some(region) = &self.sim_region {
            self.check_blob(
                "sim_region.nodes",
                &region.nodes,
                BlobUse {
                    dtype: BlobDtype::F32,
                    dims: 2,
                    last: Some(3),
                    first: None,
                },
            )?;
            self.check_blob(
                "sim_region.tetrahedra",
                &region.tetrahedra,
                BlobUse {
                    dtype: BlobDtype::U32,
                    dims: 2,
                    last: Some(4),
                    first: None,
                },
            )?;
            self.check_blob(
                "sim_region.fixed_nodes",
                &region.fixed_nodes,
                BlobUse {
                    dtype: BlobDtype::U32,
                    dims: 1,
                    last: None,
                    first: None,
                },
            )?;
            referenced.extend([&region.nodes, &region.tetrahedra, &region.fixed_nodes]);
        }
        for (name, blob) in &self.blobs {
            let at = format!("blobs.{name}");
            // 1. No entry that nothing names.
            check::ensure(
                referenced.contains(name),
                &at,
                "blob is not referenced by the manifest",
            )?;
            // 2. The path is derived from the name.
            check::ensure(
                blob.path == Blob::path_for(name),
                &format!("{at}.path"),
                "must be `blobs/` + name + `.bin`",
            )?;
            // 3. The size follows from the shape.
            check::ensure(
                blob.expected_byte_length() == Some(blob.byte_length),
                &format!("{at}.byte_length"),
                "must be 4 x the product of `shape`",
            )?;
        }

        // 7. Phase labels.
        let mut labelled = BTreeSet::new();
        for (i, label) in cycle.phase_labels.iter().enumerate() {
            let path = format!("anatomy.cycle.phase_labels[{i}].phase_index");
            check::ensure(
                label.phase_index < cycle.phase_count,
                &path,
                "must be below phase_count",
            )?;
            check::ensure(
                labelled.insert(label.phase_index),
                &path,
                "phase is labelled twice",
            )?;
        }

        // 8. Phases of the mesh and of the rehearsal.
        let recommended = self.procedure_template.rehearsal.recommended_phase_index;
        check::ensure(
            recommended < cycle.phase_count,
            "procedure_template.rehearsal.recommended_phase_index",
            "must be below phase_count",
        )?;
        if let Some(region) = &self.sim_region {
            check::ensure(
                region.rest_phase_index < cycle.phase_count,
                "sim_region.rest_phase_index",
                "must be below phase_count",
            )?;
            check::ensure(
                recommended == region.rest_phase_index,
                "procedure_template.rehearsal.recommended_phase_index",
                "must equal sim_region.rest_phase_index",
            )?;
            // 9. Replaced surfaces exist.
            for (i, id) in region.replaces_surfaces.iter().enumerate() {
                check::ensure(
                    surfaces.contains(id.as_str()),
                    &format!("sim_region.replaces_surfaces[{i}]"),
                    "must name an existing surface",
                )?;
            }
        }

        // 6, 10, 11 and 12 inside the template; 11 also needs the landmarks.
        self.procedure_template
            .check_cross_constraints()
            .map_err(|e| e.at("procedure_template"))?;
        for (i, definition) in self
            .procedure_template
            .measurement_definitions
            .iter()
            .enumerate()
        {
            if let Some(id) = &definition.landmark_id {
                check::ensure(
                    landmarks.contains(id.as_str()),
                    &format!("procedure_template.measurement_definitions[{i}].landmark_id"),
                    "must name an existing landmark",
                )?;
            }
        }
        Ok(())
    }
}

/// Why `manifest.json` cannot be used, with the code of the loading step that failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ManifestError {
    /// Steps 1, 6 or 7: not strict JSON, does not conform to the schema, or breaks a cross
    /// constraint.
    #[error("manifest is invalid: {0}")]
    Invalid(String),
    /// Step 2: `bundle_format` is a version this reader does not know.
    #[error("bundle format {0} is not supported")]
    UnsupportedFormat(u64),
}

impl ManifestError {
    /// The code reported in `shadow-reported.cases[].error`.
    #[must_use]
    pub const fn code(&self) -> CaseSyncError {
        match self {
            ManifestError::Invalid(_) => CaseSyncError::ManifestInvalid,
            ManifestError::UnsupportedFormat(_) => CaseSyncError::UnsupportedFormat,
        }
    }
}

fn parse_supported(manifest_json: &[u8]) -> Result<strict_json::Value, ManifestError> {
    let document =
        strict_json::parse(manifest_json).map_err(|e| ManifestError::Invalid(e.to_string()))?;
    if !document.is_object() {
        return Err(ManifestError::Invalid(
            "the manifest is not an object".to_owned(),
        ));
    }
    // Step 2 comes before anything else is interpreted: an unknown format version is not a
    // malformed manifest. The specification does not say what a `bundle_format` that is not a
    // version number at all is (missing, a string, `1.5`, negative); here it is a malformed
    // manifest (`manifest_invalid`), because no format can be named in the error.
    match document
        .get("bundle_format")
        .and_then(strict_json::Value::as_number)
        .and_then(strict_json::Number::as_u64_value)
    {
        Some(1) => Ok(document),
        Some(other) => Err(ManifestError::UnsupportedFormat(other)),
        None => Err(ManifestError::Invalid(
            "`bundle_format` is missing or is not a non-negative integer".to_owned(),
        )),
    }
}

/// Steps 1 and 2 of loading, plus the one value a loader may use before the signature is
/// verified: `signing.key_id`, only to pick a key of its own trust store.
pub fn signing_key_id(manifest_json: &[u8]) -> Result<KeyId, ManifestError> {
    let document = parse_supported(manifest_json)?;
    document
        .get("signing")
        .and_then(|signing| signing.get("key_id"))
        .and_then(strict_json::Value::as_str)
        .ok_or_else(|| ManifestError::Invalid("`signing.key_id` is missing".to_owned()))
        .and_then(|text| KeyId::new(text).map_err(|e| ManifestError::Invalid(e.to_string())))
}

/// Steps 1, 2, 6 and 7 of loading: strict JSON, supported format, conformance to the schema
/// and the cross constraints of group A.
///
/// The caller verifies the signature (steps 3 and 4) and the expected hash (step 5) on the
/// same bytes **before** trusting the result, and the blobs (steps 8 and 9) afterwards.
pub fn decode_manifest(manifest_json: &[u8]) -> Result<CaseManifest, ManifestError> {
    let document = parse_supported(manifest_json)?;
    let manifest: CaseManifest =
        strict_json::from_value(&document).map_err(|e| ManifestError::Invalid(e.to_string()))?;
    manifest
        .validate()
        .map_err(|e| ManifestError::Invalid(e.to_string()))?;
    manifest
        .check_cross_constraints()
        .map_err(|e| ManifestError::Invalid(e.to_string()))?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn template() -> serde_json::Value {
        json!({
            "template_format": 1,
            "template_id": "demo-template",
            "template_version": 1,
            "title": "Demo",
            "clinically_validated": false,
            "tools_enabled": ["navigate", "measure", "resect"],
            "rehearsal": {"allowed": true, "recommended_phase_index": 0, "motion_scale": 0.5},
            "views": [{"id": "front", "label": "Front",
                       "model_transform": {"translation": [0.0, 0.15, 0.0],
                                           "rotation": [0.0, 0.0, 0.0, 1.0], "scale": 2.0}}],
            "default_view": "front",
            "steps": [{"id": "inspect", "title": "Inspect", "mode": "function",
                       "tool": "navigate", "instructions": "Look around."}],
            "measurement_definitions": [
                {"id": "wall", "label": "Wall", "kind": "wall_thickness",
                 "landmark_id": null, "required_for_plan": true},
                {"id": "to-node", "label": "To node", "kind": "distance_to_landmark",
                 "landmark_id": "node", "required_for_plan": false}],
            "annotation_vocabulary": [{"id": "mark", "label": "Mark", "kind": "marker"}],
            "plan_approaches": [{"id": "a", "label": "A"}],
            "warning_thresholds": {"min_residual_thickness_mm": 5.0, "demo_values": true},
        })
    }

    fn blob(name: &str, dtype: &str, shape: &[u32]) -> serde_json::Value {
        let elements: u64 = shape.iter().map(|&d| u64::from(d)).product();
        json!({"path": format!("blobs/{name}.bin"), "dtype": dtype, "shape": shape,
               "byte_length": elements * 4, "sha256": "ab".repeat(32)})
    }

    fn manifest() -> serde_json::Value {
        json!({
            "bundle_format": 1,
            "case_id": "11111111-2222-4333-8444-555555555555",
            "case_version": 1,
            "title": "Synthetic phantom",
            "created_at": "2026-01-10T00:00:00Z",
            "synthetic": true,
            "source": {"kind": "synthetic_phantom", "generator": "gen", "generator_version": "0.1.0"},
            "deid_attestation": null,
            "units": "m",
            "anatomy": {
                "cycle": {"phase_count": 2, "cycle_duration_ms": 1000,
                          "phase_labels": [{"phase_index": 0, "label": "end_diastole"}]},
                "surfaces": [{"id": "wall", "label": "Wall", "positions": "wall_positions",
                              "indices": "wall_indices",
                              "display": {"color": [0.8, 0.2, 0.2], "opacity": 1.0}}],
            },
            "sim_region": {
                "nodes": "sim_nodes", "tetrahedra": "sim_tets", "fixed_nodes": "sim_fixed",
                "rest_phase_index": 0, "replaces_surfaces": ["wall"],
                "material": {"model": "xpbd_isotropic", "density_kg_m3": 1050.0,
                             "distance_compliance": 0.0001, "volume_compliance": 0.0,
                             "validated": false, "note": "demo"},
            },
            "landmarks": [
                {"id": "node", "label": "Node", "role": "risk_structure", "kind": "hard_limit",
                 "geometry": {"type": "sphere", "center": [0.0, 0.01, 0.0], "radius_m": 0.004},
                 "uncertainty_margin_m": 0.002, "origin": "synthetic", "demo_value": true},
                {"id": "axis", "label": "Axis", "role": "reference", "kind": "advisory",
                 "geometry": {"type": "polyline", "points": [[0.0, 0.0, 0.0], [0.0, 0.1, 0.0]],
                              "closed": false},
                 "uncertainty_margin_m": 0.0, "origin": "synthetic", "demo_value": true}],
            "procedure_template": template(),
            "blobs": {
                "wall_positions": blob("wall_positions", "f32", &[2, 8, 3]),
                "wall_indices": blob("wall_indices", "u32", &[12, 3]),
                "sim_nodes": blob("sim_nodes", "f32", &[8, 3]),
                "sim_tets": blob("sim_tets", "u32", &[5, 4]),
                "sim_fixed": blob("sim_fixed", "u32", &[0]),
            },
            "signing": {"key_id": "case-signing-key-1", "algorithm": "ed25519"},
        })
    }

    fn decode(value: &serde_json::Value) -> Result<CaseManifest, ManifestError> {
        decode_manifest(&serde_json::to_vec(value).unwrap())
    }

    fn with(pointer: &str, value: serde_json::Value) -> serde_json::Value {
        let mut doc = manifest();
        *doc.pointer_mut(pointer)
            .unwrap_or_else(|| panic!("no {pointer}")) = value;
        doc
    }

    #[test]
    fn a_consistent_manifest_decodes_and_round_trips() {
        let value = manifest();
        let parsed = decode(&value).unwrap();
        assert!(parsed.is_rehearsable());
        assert!(parsed.landmark("node").is_some());
        assert!(parsed.landmark("nope").is_none());
        assert!(parsed.surface("wall").is_some());
        assert_eq!(
            parsed.procedure_template.default_model_transform().scale,
            2.0
        );
        assert!(parsed.procedure_template.enables(Tool::Resect));
        assert!(!parsed.procedure_template.enables(Tool::Incise));
        let text = serde_json::to_string(&parsed).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            value
        );
        let empty = &parsed.blobs[&Slug::new("sim_fixed").unwrap()];
        assert_eq!(empty.element_count(), Some(0));
        assert_eq!(empty.expected_byte_length(), Some(0));
    }

    #[test]
    fn loading_steps_report_the_right_code() {
        let bytes = serde_json::to_vec(&manifest()).unwrap();
        assert_eq!(
            signing_key_id(&bytes).unwrap().as_str(),
            "case-signing-key-1"
        );

        let future = serde_json::to_vec(&with("/bundle_format", json!(2))).unwrap();
        for result in [
            signing_key_id(&future).map(|_| ()),
            decode_manifest(&future).map(|_| ()),
        ] {
            let error = result.unwrap_err();
            assert_eq!(error, ManifestError::UnsupportedFormat(2));
            assert_eq!(error.code(), CaseSyncError::UnsupportedFormat);
        }
        let invalid: [&[u8]; 6] = [
            b"",
            b"not json",
            b"[]",
            br#"{"bundle_format":1,"bundle_format":1}"#,
            br#"{"bundle_format":"1"}"#,
            br#"{"signing":{"key_id":"k"}}"#,
        ];
        for bytes in invalid {
            let error = signing_key_id(bytes).unwrap_err();
            assert_eq!(error.code(), CaseSyncError::ManifestInvalid, "{bytes:?}");
            assert_eq!(
                decode_manifest(bytes).unwrap_err().code(),
                CaseSyncError::ManifestInvalid
            );
        }
        // A supported format without a usable key identifier.
        assert!(matches!(
            signing_key_id(br#"{"bundle_format":1,"signing":{"key_id":"has space"}}"#),
            Err(ManifestError::Invalid(_))
        ));
        assert!(matches!(
            signing_key_id(br#"{"bundle_format":1}"#),
            Err(ManifestError::Invalid(_))
        ));
    }

    #[test]
    fn schema_rules_are_enforced() {
        let invalid = [
            with("/units", json!("mm")),
            with("/synthetic", json!(false)),
            with("/source/kind", json!("deidentified_study")),
            with("/sim_region/material/validated", json!(true)),
            with("/sim_region/material/density_kg_m3", json!(0)),
            with("/sim_region/material/model", json!("fem")),
            with("/blobs/sim_nodes/path", json!("blobs/../../etc/passwd")),
            with("/blobs/sim_nodes/path", json!("sim_nodes.bin")),
            with("/blobs/sim_nodes/dtype", json!("f64")),
            with("/blobs/sim_nodes/shape", json!([])),
            with("/blobs/sim_nodes/shape", json!([1, 2, 3, 4])),
            with(
                "/landmarks/0/geometry",
                json!({"type": "point", "position": [0.0, 0.0, 0.0]}),
            ),
            with("/landmarks/0/geometry/radius_m", json!(0)),
            with("/landmarks/1/geometry/points", json!([[0.0, 0.0, 0.0]])),
            with("/landmarks/0/uncertainty_margin_m", json!(1.5)),
            with("/anatomy/cycle/phase_count", json!(0)),
            with("/anatomy/cycle/cycle_duration_ms", json!(60_001)),
            with("/anatomy/surfaces", json!([])),
            with("/anatomy/surfaces/0/display/color", json!([0.1, 0.2, 1.2])),
            with("/anatomy/surfaces/0/display/color", json!([0.1, 0.2])),
            with("/signing/algorithm", json!("rsa")),
            with("/title", json!("")),
            with("/procedure_template/clinically_validated", json!(true)),
            with(
                "/procedure_template/tools_enabled",
                json!(["measure", "resect"]),
            ),
            with(
                "/procedure_template/tools_enabled",
                json!(["navigate", "navigate"]),
            ),
            with("/procedure_template/rehearsal/motion_scale", json!(1.5)),
            with(
                "/procedure_template/warning_thresholds/min_residual_thickness_mm",
                json!(0),
            ),
            with("/procedure_template/steps/0/tool", json!("laser")),
        ];
        for doc in &invalid {
            let error = decode(doc).unwrap_err();
            assert_eq!(error.code(), CaseSyncError::ManifestInvalid);
        }
        // Only two blobs is the minimum; one is not enough for any manifest.
        let mut one = manifest();
        one["blobs"]
            .as_object_mut()
            .unwrap()
            .retain(|name, _| name == "wall_positions");
        assert!(decode(&one).is_err());
        // Unknown members are refused at every level.
        let mut extra = manifest();
        extra["patient_name"] = json!("x");
        assert!(decode(&extra).is_err());
        let mut extra = manifest();
        extra["landmarks"][0]["geometry"]["extra"] = json!(1);
        assert!(decode(&extra).is_err());
    }

    #[test]
    fn study_manifests_need_an_attestation() {
        let attestation = json!({
            "attestation_format": 1,
            "attestation_id": "66666666-7777-4888-9999-aaaaaaaaaaaa",
            "performed_at": "2026-01-09T00:00:00Z",
            "performed_on_premises": true,
            "tool": {"name": "deid", "version": "0.1.0"},
            "profile": {"name": "subset", "version": "1", "validated": false},
            "input": {"series_count": 1, "instance_count": 120},
            "actions": {"attributes_removed": 10, "attributes_replaced": 2, "uids_remapped": 3,
                        "private_attributes_removed": true, "dates_shifted": false},
            "burned_in_annotations": {"check": "declared_attribute_only", "instances_rejected": 0},
            "report_sha256": "cd".repeat(32),
            "limitations": ["Pixel data is not inspected."],
        });
        let parsed: DeidAttestation = serde_json::from_value(attestation.clone()).unwrap();
        parsed.validate().unwrap();
        let text = serde_json::to_string(&parsed).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            attestation
        );

        let mut study = manifest();
        study["source"]["kind"] = json!("deidentified_study");
        study["synthetic"] = json!(false);
        assert!(decode(&study).is_err(), "a study without attestation");
        study["deid_attestation"] = attestation.clone();
        decode(&study).unwrap();
        let mut phantom = manifest();
        phantom["deid_attestation"] = attestation.clone();
        assert!(decode(&phantom).is_err(), "a phantom with attestation");

        let bad = |pointer: &str, value: serde_json::Value| {
            let mut doc = attestation.clone();
            *doc.pointer_mut(pointer).unwrap() = value;
            serde_json::from_value::<DeidAttestation>(doc)
                .map_err(|e| e.to_string())
                .and_then(|a| a.validate().map_err(|e| e.to_string()))
                .is_err()
        };
        assert!(bad("/performed_on_premises", json!(false)));
        assert!(bad("/profile/validated", json!(true)));
        assert!(bad("/limitations", json!([])));
        assert!(bad("/limitations", json!([""])));
        assert!(bad("/input/series_count", json!(0)));
        assert!(bad("/input/instance_count", json!(10_000_001)));
        assert!(bad("/burned_in_annotations/check", json!("pixel_analysis")));
        assert!(bad("/attestation_format", json!(2)));
        let mut with_patient = attestation;
        with_patient["patient_id"] = json!("x");
        assert!(serde_json::from_value::<DeidAttestation>(with_patient).is_err());
    }

    #[test]
    fn cross_constraints_of_group_a() {
        // Each entry breaks exactly one constraint; the path names the member at fault.
        let cases: Vec<(&str, serde_json::Value, &str)> = vec![
            (
                "1 missing blob",
                with("/anatomy/surfaces/0/positions", json!("nowhere")),
                "anatomy.surfaces[0].positions",
            ),
            (
                "2 path",
                with("/blobs/sim_nodes/path", json!("blobs/other.bin")),
                "blobs.sim_nodes.path",
            ),
            (
                "3 length",
                with("/blobs/sim_nodes/byte_length", json!(95)),
                "blobs.sim_nodes.byte_length",
            ),
            (
                "4 dtype",
                with("/blobs/sim_nodes/dtype", json!("u32")),
                "blobs.sim_nodes.dtype",
            ),
            (
                "4 dims",
                with("/blobs/sim_tets", blob("sim_tets", "u32", &[20])),
                "blobs.sim_tets.shape",
            ),
            (
                "4 last",
                with("/blobs/sim_tets", blob("sim_tets", "u32", &[5, 3])),
                "blobs.sim_tets.shape",
            ),
            (
                "4 phases",
                with(
                    "/blobs/wall_positions",
                    blob("wall_positions", "f32", &[3, 8, 3]),
                ),
                "blobs.wall_positions.shape",
            ),
            (
                "4 fixed",
                with("/blobs/sim_fixed", blob("sim_fixed", "u32", &[2, 1])),
                "blobs.sim_fixed.shape",
            ),
            (
                "7 range",
                with("/anatomy/cycle/phase_labels/0/phase_index", json!(2)),
                "anatomy.cycle.phase_labels[0].phase_index",
            ),
            (
                "7 repeat",
                with(
                    "/anatomy/cycle/phase_labels",
                    json!([{"phase_index": 1, "label": "a"}, {"phase_index": 1, "label": "b"}]),
                ),
                "anatomy.cycle.phase_labels[1].phase_index",
            ),
            (
                "8 rest",
                with("/sim_region/rest_phase_index", json!(1)),
                "procedure_template.rehearsal.recommended_phase_index",
            ),
            (
                "8 recommended",
                with(
                    "/procedure_template/rehearsal/recommended_phase_index",
                    json!(7),
                ),
                "procedure_template.rehearsal.recommended_phase_index",
            ),
            (
                "9 replaces",
                with("/sim_region/replaces_surfaces", json!(["ghost"])),
                "sim_region.replaces_surfaces[0]",
            ),
            (
                "10 default view",
                with("/procedure_template/default_view", json!("back")),
                "procedure_template.default_view",
            ),
            (
                "11 missing",
                with(
                    "/procedure_template/measurement_definitions/1/landmark_id",
                    json!(null),
                ),
                "procedure_template.measurement_definitions[1].landmark_id",
            ),
            (
                "11 unexpected",
                with(
                    "/procedure_template/measurement_definitions/0/landmark_id",
                    json!("node"),
                ),
                "procedure_template.measurement_definitions[0].landmark_id",
            ),
            (
                "11 unknown",
                with(
                    "/procedure_template/measurement_definitions/1/landmark_id",
                    json!("ghost"),
                ),
                "procedure_template.measurement_definitions[1].landmark_id",
            ),
            (
                "12 tool",
                with("/procedure_template/steps/0/tool", json!("incise")),
                "procedure_template.steps[0].tool",
            ),
        ];
        for (name, doc, path) in cases {
            let parsed: CaseManifest = serde_json::from_value(doc.clone()).unwrap();
            parsed
                .validate()
                .unwrap_or_else(|e| panic!("{name}: schema rules must hold: {e}"));
            let error = parsed.check_cross_constraints().unwrap_err();
            assert_eq!(error.path, path, "{name}: {error}");
            assert_eq!(
                decode(&doc).unwrap_err().code(),
                CaseSyncError::ManifestInvalid,
                "{name}"
            );
        }

        // 1. An entry that nothing names.
        let mut orphan = manifest();
        orphan["blobs"]["orphan"] = blob("orphan", "f32", &[1]);
        let parsed: CaseManifest = serde_json::from_value(orphan).unwrap();
        assert_eq!(
            parsed.check_cross_constraints().unwrap_err().path,
            "blobs.orphan"
        );

        // 6. Repeated identifiers in each list.
        let duplicate = |pointer: &str| {
            let mut doc = manifest();
            let list = doc.pointer_mut(pointer).unwrap().as_array_mut().unwrap();
            let first = list[0].clone();
            list.push(first);
            let parsed: CaseManifest = serde_json::from_value(doc).unwrap();
            parsed.check_cross_constraints().unwrap_err().path
        };
        assert_eq!(duplicate("/anatomy/surfaces"), "anatomy.surfaces[1].id");
        assert_eq!(duplicate("/landmarks"), "landmarks[2].id");
        assert_eq!(
            duplicate("/procedure_template/views"),
            "procedure_template.views[1].id"
        );
        assert_eq!(
            duplicate("/procedure_template/steps"),
            "procedure_template.steps[1].id"
        );
        assert_eq!(
            duplicate("/procedure_template/measurement_definitions"),
            "procedure_template.measurement_definitions[2].id"
        );
        assert_eq!(
            duplicate("/procedure_template/annotation_vocabulary"),
            "procedure_template.annotation_vocabulary[1].id"
        );
        assert_eq!(
            duplicate("/procedure_template/plan_approaches"),
            "procedure_template.plan_approaches[1].id"
        );

        // A case without simulation region only needs its surfaces.
        let mut view_only = manifest();
        view_only["sim_region"] = json!(null);
        let blobs = view_only["blobs"].as_object_mut().unwrap();
        blobs.retain(|name, _| name.starts_with("wall_"));
        view_only["procedure_template"]["rehearsal"]["recommended_phase_index"] = json!(1);
        let parsed = decode(&view_only).unwrap();
        assert!(!parsed.is_rehearsable());

        // A shape whose product overflows is an inconsistency, not a panic.
        let mut huge = manifest();
        huge["blobs"]["wall_positions"]["shape"] = json!([2, 4_294_967_295u32, 3]);
        let parsed: CaseManifest = serde_json::from_value(huge).unwrap();
        assert_eq!(
            parsed.check_cross_constraints().unwrap_err().path,
            "blobs.wall_positions.byte_length"
        );
        let overflow = Blob {
            path: "blobs/x.bin".to_owned(),
            dtype: BlobDtype::F32,
            shape: vec![u32::MAX, u32::MAX, u32::MAX],
            byte_length: 0,
            sha256: Sha256Hex::ZERO,
        };
        assert_eq!(overflow.element_count(), None);
        assert_eq!(overflow.expected_byte_length(), None);
    }

    #[test]
    fn default_view_falls_back_to_the_contract_default() {
        let mut doc = template();
        doc["default_view"] = json!(null);
        let parsed: ProcedureTemplate = serde_json::from_value(doc).unwrap();
        parsed.validate().unwrap();
        assert_eq!(parsed.default_model_transform(), Transform::DEFAULT_MODEL);
    }
}
