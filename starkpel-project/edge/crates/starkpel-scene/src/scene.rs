//! Scene state that is not simulation: model transform, clip plane, measurements, annotations,
//! mode, tool and playback, and its conversion to the pieces of the WebSocket `scene_state`.
//!
//! Frames (`specs/coordinate-frames.md`, section 3): the model transform takes the case frame
//! to the table frame, `p_table = translation + rotate(rotation, scale × p_case)`. The clip
//! plane, measurements and annotations are kept in the **case frame**, so that they stay
//! attached to the anatomy when the model is moved.
//!
//! Command preconditions that involve the session or the supervisor are the runtime's
//! (`specs/ws-protocol.md`, section 7.4); the helpers here only check what depends on the
//! scene and the case (`tool_not_enabled`, `invalid_in_mode`, `no_sim_region`…).

use glam::{Quat, Vec3};
use starkpel_core::common::{
    Annotation, AnnotationKind, CommandRejectReason, DestructiveTool, Measurement, MeasurementKind,
    MeasurementUnit, Mode, Plane, Tool, Transform,
};
use starkpel_core::ids::Slug;
use starkpel_core::math::{quat_from_contract, MathError, Plane3, Similarity};
use starkpel_core::ws::PlaybackState;
use starkpel_core::{ContractError, Validate};
use thiserror::Error;

use crate::case::CaseData;
use crate::landmarks::{LandmarkError, LandmarkSet, Probe};
use crate::playback::{CyclePlayer, PlaybackError};

/// Most measurements a `scene_state` can carry.
pub const MAX_MEASUREMENTS: usize = 256;
/// Most annotations a `scene_state` can carry.
pub const MAX_ANNOTATIONS: usize = 256;
/// Largest scale factor of the contract (`common.transform.scale`).
const CONTRACT_MAX_SCALE: f32 = 1000.0;

/// Errors of the scene operations. On error nothing changes.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum SceneError {
    /// A coordinate, factor or value is NaN or infinite.
    #[error("non-finite input")]
    NonFinite,
    /// Scale limits must satisfy `0 < min <= max <= 1000`.
    #[error("scale limits must satisfy 0 < min <= max <= 1000")]
    InvalidScaleLimits,
    /// A scale factor that is not greater than zero.
    #[error("scale factors must be greater than zero")]
    NonPositiveFactor,
    /// A transform whose scale is outside the configured limits.
    #[error("scale {0} is outside the configured limits")]
    ScaleOutOfLimits(f32),
    /// A geometric value the contract refuses (zero normal, degenerate quaternion…).
    #[error(transparent)]
    Math(#[from] MathError),
    /// The measurement list is full.
    #[error("at most 256 measurements")]
    TooManyMeasurements,
    /// The annotation list is full.
    #[error("at most 256 annotations")]
    TooManyAnnotations,
    /// No measurement with this identifier.
    #[error("no measurement {0}")]
    UnknownMeasurement(u64),
    /// No annotation with this identifier.
    #[error("no annotation {0}")]
    UnknownAnnotation(u64),
    /// The value would not conform to its contract.
    #[error(transparent)]
    Contract(#[from] ContractError),
    /// A landmark query failed.
    #[error(transparent)]
    Landmark(#[from] LandmarkError),
    /// A playback operation failed.
    #[error(transparent)]
    Playback(#[from] PlaybackError),
    /// A polyline needs at least two points.
    #[error("a polyline needs at least two points")]
    TooFewPoints,
    /// The measurement or annotation identifiers of a snapshot are not strictly increasing.
    #[error("snapshot identifiers must be strictly increasing")]
    SnapshotIdentifiers,
}

fn strictly_increasing(ids: impl Iterator<Item = u64>) -> bool {
    let mut last: Option<u64> = None;
    for id in ids {
        if last.is_some_and(|l| l >= id) {
            return false;
        }
        last = Some(id);
    }
    true
}

/// Distance between two points in millimetres (metres in, binary64 arithmetic).
#[must_use]
pub fn point_distance_mm(a: Vec3, b: Vec3) -> f64 {
    a.as_dvec3().distance(b.as_dvec3()) * 1000.0
}

/// Length of an open polyline in millimetres (metres in). It needs at least two finite points.
///
/// v1 of the contracts has no measurement kind for a polyline length (a length measurement has
/// exactly two points), so this value is not carried in `scene_state.measurements`.
pub fn polyline_length_mm(points: &[Vec3]) -> Result<f64, SceneError> {
    if points.len() < 2 {
        return Err(SceneError::TooFewPoints);
    }
    if points.iter().any(|p| !p.is_finite()) {
        return Err(SceneError::NonFinite);
    }
    Ok(points
        .windows(2)
        .map(|w| point_distance_mm(w[0], w[1]))
        .sum())
}

/// Allowed range of the model scale factor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScaleLimits {
    min: f32,
    max: f32,
}

impl ScaleLimits {
    /// Default limits: 0.1 to 10. **Provisional design values**, to be validated with users;
    /// not derived from any display.
    pub const DEFAULT: ScaleLimits = ScaleLimits {
        min: 0.1,
        max: 10.0,
    };

    /// Limits with `0 < min <= max <= 1000` (the contract range of `scale`).
    pub fn new(min: f32, max: f32) -> Result<Self, SceneError> {
        let ok = min.is_finite() && max.is_finite() && min > 0.0 && min <= max;
        if !ok || max > CONTRACT_MAX_SCALE {
            return Err(SceneError::InvalidScaleLimits);
        }
        Ok(Self { min, max })
    }

    /// Smallest scale.
    #[must_use]
    pub fn min(&self) -> f32 {
        self.min
    }

    /// Largest scale.
    #[must_use]
    pub fn max(&self) -> f32 {
        self.max
    }

    /// `scale` brought into the limits.
    #[must_use]
    pub fn clamp(&self, scale: f32) -> f32 {
        scale.clamp(self.min, self.max)
    }

    /// Whether `scale` is within the limits.
    #[must_use]
    pub fn contains(&self, scale: f32) -> bool {
        scale >= self.min && scale <= self.max
    }
}

impl Default for ScaleLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// What a scaling did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScaleOutcome {
    /// Factor actually applied.
    pub applied_factor: f32,
    /// Whether the requested factor was reduced to respect the limits.
    pub clamped: bool,
}

/// The model transform (case frame → table frame) with its default and its scale limits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelTransform {
    current: Similarity,
    default: Similarity,
    limits: ScaleLimits,
    default_clamped: bool,
}

impl ModelTransform {
    /// Starts at `default` (for a case, [`CaseData::default_model_transform`]), which must be
    /// a contract `transform`. A default scale outside the limits is brought into them, and
    /// [`Self::default_was_clamped`] says so.
    pub fn new(default: &Transform, limits: ScaleLimits) -> Result<Self, SceneError> {
        default.validate().map_err(|e| e.at("model_transform"))?;
        let mut similarity = Similarity::from_contract(default)?;
        let clamped_scale = limits.clamp(similarity.scale);
        let default_clamped = clamped_scale != similarity.scale;
        similarity.scale = clamped_scale;
        Ok(Self {
            current: similarity,
            default: similarity,
            limits,
            default_clamped,
        })
    }

    /// The current transform.
    #[must_use]
    pub fn current(&self) -> Similarity {
        self.current
    }

    /// The transform `reset` returns to.
    #[must_use]
    pub fn default_transform(&self) -> Similarity {
        self.default
    }

    /// Whether the default of the case had to be brought into the scale limits.
    #[must_use]
    pub fn default_was_clamped(&self) -> bool {
        self.default_clamped
    }

    /// The scale limits.
    #[must_use]
    pub fn limits(&self) -> ScaleLimits {
        self.limits
    }

    /// The contract form (`scene_state.model_transform`).
    #[must_use]
    pub fn to_contract(&self) -> Transform {
        self.current.to_contract()
    }

    /// Makes `candidate` current only if its scale is within the limits and it is a contract
    /// `transform` (translation within ±1e6 m); otherwise nothing changes. Every setter goes
    /// through here, so the current transform can always be published in `scene_state`.
    fn commit(&mut self, candidate: Similarity) -> Result<(), SceneError> {
        if !self.limits.contains(candidate.scale) {
            return Err(SceneError::ScaleOutOfLimits(candidate.scale));
        }
        candidate
            .to_contract()
            .validate()
            .map_err(|e| e.at("model_transform"))?;
        self.current = candidate;
        Ok(())
    }

    /// Replaces the transform. A scale outside the limits, or a translation outside the
    /// contract range, is refused.
    pub fn set(&mut self, transform: Similarity) -> Result<(), SceneError> {
        let checked = Similarity::new(transform.translation, transform.rotation, transform.scale)?;
        self.commit(checked)
    }

    /// Back to the default.
    pub fn reset(&mut self) {
        self.current = self.default;
    }

    /// Moves the model by `delta` metres in the table frame. A result outside the contract
    /// range (±1e6 m per component) is refused.
    pub fn translate(&mut self, delta: Vec3) -> Result<(), SceneError> {
        let translation = self.current.translation + delta;
        if !translation.is_finite() {
            return Err(SceneError::NonFinite);
        }
        self.commit(Similarity {
            translation,
            ..self.current
        })
    }

    /// Rotates the model by `rotation` (renormalised; refused below norm 0.5) about `pivot`,
    /// a point of the table frame that stays where it is. A resulting translation outside the
    /// contract range is refused.
    pub fn rotate_about(&mut self, rotation: Quat, pivot: Vec3) -> Result<(), SceneError> {
        let q = quat_from_contract(rotation.to_array())?;
        if !pivot.is_finite() {
            return Err(SceneError::NonFinite);
        }
        let translation = pivot + q * (self.current.translation - pivot);
        let next = Similarity::new(translation, q * self.current.rotation, self.current.scale)?;
        self.commit(next)
    }

    /// Scales the model by `factor` about `pivot` (table frame). The resulting scale is
    /// brought into the limits; the outcome says which factor was applied. A resulting
    /// translation outside the contract range is refused.
    pub fn scale_about(&mut self, factor: f32, pivot: Vec3) -> Result<ScaleOutcome, SceneError> {
        if !factor.is_finite() || !pivot.is_finite() {
            return Err(SceneError::NonFinite);
        }
        if factor <= 0.0 {
            return Err(SceneError::NonPositiveFactor);
        }
        let wanted = self.current.scale * factor;
        if !wanted.is_finite() {
            return Err(SceneError::NonFinite);
        }
        let scale = self.limits.clamp(wanted);
        let applied = scale / self.current.scale;
        let translation = pivot + (self.current.translation - pivot) * applied;
        let next = Similarity::new(translation, self.current.rotation, scale)?;
        self.commit(next)?;
        Ok(ScaleOutcome {
            applied_factor: applied,
            clamped: scale != wanted,
        })
    }

    /// Applies `delta`, a similarity of the table frame, after the current transform
    /// (`delta ∘ current`), as a two-hand gesture produces it. A result outside the scale
    /// limits (use [`Self::scale_about`] to clamp) or the contract range is refused.
    pub fn compose(&mut self, delta: &Similarity) -> Result<(), SceneError> {
        let checked = Similarity::new(delta.translation, delta.rotation, delta.scale)?;
        self.set(checked.after(&self.current))
    }

    /// A point of the case frame in the table frame.
    #[must_use]
    pub fn case_to_table(&self, p: Vec3) -> Vec3 {
        self.current.transform_point(p)
    }

    /// A point of the table frame in the case frame:
    /// `rotate(conj(rotation), p - translation) / scale`.
    #[must_use]
    pub fn table_to_case(&self, p: Vec3) -> Vec3 {
        (self.current.rotation.conjugate() * (p - self.current.translation)) / self.current.scale
    }

    /// A direction (normal) of the case frame in the table frame: rotation only.
    #[must_use]
    pub fn case_direction_to_table(&self, d: Vec3) -> Vec3 {
        self.current.rotation * d
    }

    /// A direction of the table frame in the case frame: rotation only.
    #[must_use]
    pub fn table_direction_to_case(&self, d: Vec3) -> Vec3 {
        self.current.rotation.conjugate() * d
    }
}

/// The clip plane, kept in the case frame; it can be switched off without losing it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipPlane {
    /// The plane in the case frame. The half-space `dot(p - point, normal) < 0` is hidden.
    pub plane: Plane3,
    /// Whether it is applied.
    pub enabled: bool,
}

/// Mode, phase, topology version and tick at which a measurement or annotation is taken.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasureContext {
    /// Mode at that moment.
    pub mode: Mode,
    /// Phase position at that moment.
    pub phase: f64,
    /// Surface topology version it refers to.
    pub topology_version: u32,
    /// Tick.
    pub tick: u64,
}

/// The scene state of one connection-independent table session: everything of `scene_state`
/// that is neither simulation, supervisor, session nor input.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneState {
    transform: ModelTransform,
    clip: Option<ClipPlane>,
    measurements: Vec<Measurement>,
    annotations: Vec<Annotation>,
    next_measurement_id: u64,
    next_annotation_id: u64,
    mode: Mode,
    tool: Tool,
    tool_armed: bool,
    player: CyclePlayer,
}

/// The pieces of `scene_state` this crate owns, already checked against their contracts.
#[derive(Debug, Clone, PartialEq)]
pub struct ScenePieces {
    /// `mode`.
    pub mode: Mode,
    /// `tool`.
    pub tool: Tool,
    /// `tool_armed`.
    pub tool_armed: bool,
    /// `playback`.
    pub playback: PlaybackState,
    /// `model_transform`.
    pub model_transform: Transform,
    /// `clip_plane` (case frame), `None` when there is none or it is switched off.
    pub clip_plane: Option<Plane>,
    /// `measurements`, by identifier.
    pub measurements: Vec<Measurement>,
    /// `annotations`, by identifier.
    pub annotations: Vec<Annotation>,
}

impl ScenePieces {
    /// Writes the pieces into a `scene_state` the runtime is building.
    pub fn apply_to(self, state: &mut starkpel_core::ws::SceneState) {
        state.mode = self.mode;
        state.tool = self.tool;
        state.tool_armed = self.tool_armed;
        state.playback = self.playback;
        state.model_transform = self.model_transform;
        state.clip_plane = self.clip_plane;
        state.measurements = self.measurements;
        state.annotations = self.annotations;
    }
}

/// What `snapshot save` keeps of the scene (`specs/ws-protocol.md`, section 7.4): transform,
/// clip plane, measurements and annotations. The simulation part is kept by the runtime.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneSnapshot {
    /// Model transform.
    pub transform: Similarity,
    /// Clip plane.
    pub clip: Option<ClipPlane>,
    /// Measurements.
    pub measurements: Vec<Measurement>,
    /// Annotations.
    pub annotations: Vec<Annotation>,
}

/// What a mode change did, for the events and records the runtime writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeChange {
    /// The mode changed.
    pub changed: bool,
    /// A destructive tool was armed and is now disarmed.
    pub disarmed: bool,
    /// The tool was switched to `navigate`.
    pub tool_reset: bool,
}

impl SceneState {
    /// The initial state for a case: default transform of the template, no clip plane, no
    /// measurements or annotations, mode `function`, tool `navigate`, playback at phase 0.
    pub fn new(
        case: &CaseData,
        limits: ScaleLimits,
        tick_rate_hz: u32,
    ) -> Result<Self, SceneError> {
        let player = CyclePlayer::for_case(case, tick_rate_hz)?;
        Self::with_parts(&case.default_model_transform(), limits, player)
    }

    /// The initial state from its parts (no case needed; for tests and tools).
    pub fn with_parts(
        default_transform: &Transform,
        limits: ScaleLimits,
        player: CyclePlayer,
    ) -> Result<Self, SceneError> {
        Ok(Self {
            transform: ModelTransform::new(default_transform, limits)?,
            clip: None,
            measurements: Vec::new(),
            annotations: Vec::new(),
            next_measurement_id: 1,
            next_annotation_id: 1,
            mode: Mode::Function,
            tool: Tool::Navigate,
            tool_armed: false,
            player,
        })
    }

    // ---- transform ---------------------------------------------------------------------------

    /// The model transform.
    #[must_use]
    pub fn transform(&self) -> &ModelTransform {
        &self.transform
    }

    /// The model transform, to move, rotate or scale the model.
    pub fn transform_mut(&mut self) -> &mut ModelTransform {
        &mut self.transform
    }

    // ---- playback ----------------------------------------------------------------------------

    /// The 4D player.
    #[must_use]
    pub fn player(&self) -> &CyclePlayer {
        &self.player
    }

    /// The 4D player, to play, pause, seek or advance it.
    pub fn player_mut(&mut self) -> &mut CyclePlayer {
        &mut self.player
    }

    // ---- clip plane --------------------------------------------------------------------------

    /// The clip plane, if any.
    #[must_use]
    pub fn clip_plane(&self) -> Option<&ClipPlane> {
        self.clip.as_ref()
    }

    /// Sets an enabled clip plane given in the case frame. A point outside the contract range
    /// (±1e6 m per component) is refused, so the plane can always be published.
    pub fn set_clip_plane_case(&mut self, point: Vec3, normal: Vec3) -> Result<(), SceneError> {
        let plane = Plane3::new(point, normal)?;
        plane
            .to_contract()
            .validate()
            .map_err(|e| e.at("clip_plane"))?;
        self.clip = Some(ClipPlane {
            plane,
            enabled: true,
        });
        Ok(())
    }

    /// Sets an enabled clip plane given in the table frame (for instance the flat-hand
    /// gesture); it is stored in the case frame through the current model transform.
    pub fn set_clip_plane_table(&mut self, point: Vec3, normal: Vec3) -> Result<(), SceneError> {
        if !point.is_finite() || !normal.is_finite() {
            return Err(SceneError::NonFinite);
        }
        let point = self.transform.table_to_case(point);
        let normal = self.transform.table_direction_to_case(normal);
        self.set_clip_plane_case(point, normal)
    }

    /// Switches the clip plane on or off; `false` if there is none.
    pub fn set_clip_enabled(&mut self, enabled: bool) -> bool {
        match &mut self.clip {
            Some(clip) => {
                clip.enabled = enabled;
                true
            }
            None => false,
        }
    }

    /// Removes the clip plane.
    pub fn clear_clip_plane(&mut self) {
        self.clip = None;
    }

    /// Whether the enabled clip plane hides a point of the case frame.
    #[must_use]
    pub fn clip_hides(&self, p_case: Vec3) -> bool {
        self.clip
            .as_ref()
            .is_some_and(|c| c.enabled && c.plane.hides(p_case))
    }

    // ---- measurements ------------------------------------------------------------------------

    /// The measurements, by identifier.
    #[must_use]
    pub fn measurements(&self) -> &[Measurement] {
        &self.measurements
    }

    /// A measurement by identifier.
    #[must_use]
    pub fn measurement(&self, id: u64) -> Option<&Measurement> {
        self.measurements.iter().find(|m| m.id == id)
    }

    fn push_measurement(&mut self, mut measurement: Measurement) -> Result<u64, SceneError> {
        if self.measurements.len() >= MAX_MEASUREMENTS {
            return Err(SceneError::TooManyMeasurements);
        }
        measurement.id = self.next_measurement_id;
        measurement.validate()?;
        self.next_measurement_id += 1;
        let id = measurement.id;
        self.measurements.push(measurement);
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    fn length_measurement(
        kind: MeasurementKind,
        a: Vec3,
        b: Vec3,
        value: f64,
        ctx: &MeasureContext,
        label: Option<String>,
        definition_id: Option<Slug>,
        landmark_id: Option<Slug>,
    ) -> Result<Measurement, SceneError> {
        if !a.is_finite() || !b.is_finite() || !value.is_finite() {
            return Err(SceneError::NonFinite);
        }
        Ok(Measurement {
            id: 0,
            kind,
            label,
            definition_id,
            landmark_id,
            points: vec![a.to_array(), b.to_array()],
            value,
            unit: MeasurementUnit::Mm,
            mode: ctx.mode,
            phase: ctx.phase,
            topology_version: ctx.topology_version,
            tick: ctx.tick,
            stale: false,
        })
    }

    /// Adds a point-to-point distance between two points of the case frame, in millimetres.
    pub fn add_distance(
        &mut self,
        a: Vec3,
        b: Vec3,
        ctx: &MeasureContext,
        label: Option<String>,
        definition_id: Option<Slug>,
    ) -> Result<u64, SceneError> {
        let m = Self::length_measurement(
            MeasurementKind::Distance,
            a,
            b,
            point_distance_mm(a, b),
            ctx,
            label,
            definition_id,
            None,
        )?;
        self.push_measurement(m)
    }

    /// Adds a `distance_to_landmark` (`specs/case-bundle.md`, section 4): the points are the
    /// chosen point and the closest point of the landmark geometry; the value is
    /// `1000 × d(p)`.
    pub fn add_distance_to_landmark(
        &mut self,
        landmarks: &LandmarkSet,
        landmark_id: &str,
        p: Vec3,
        ctx: &MeasureContext,
        label: Option<String>,
        definition_id: Option<Slug>,
    ) -> Result<u64, SceneError> {
        let d = landmarks.distance_to(landmark_id, &Probe::Point(p))?;
        let m = Self::length_measurement(
            MeasurementKind::DistanceToLandmark,
            p,
            d.closest_on_landmark,
            d.distance_m * 1000.0,
            ctx,
            label,
            definition_id,
            Some(d.id),
        )?;
        self.push_measurement(m)
    }

    /// Adds a wall thickness: the segment across the wall from `entry`, the picked surface
    /// point, along the inward local normal to `exit` on the opposite surface (case frame;
    /// `common.measurement.kind`). Finding `exit` is the runtime's (it needs the surface). The
    /// value is the length of that segment in millimetres, so value and points always agree.
    pub fn add_wall_thickness(
        &mut self,
        entry: Vec3,
        exit: Vec3,
        ctx: &MeasureContext,
        label: Option<String>,
        definition_id: Option<Slug>,
    ) -> Result<u64, SceneError> {
        let m = Self::length_measurement(
            MeasurementKind::WallThickness,
            entry,
            exit,
            point_distance_mm(entry, exit),
            ctx,
            label,
            definition_id,
            None,
        )?;
        self.push_measurement(m)
    }

    /// Adds a volume in cubic millimetres computed by the runtime (for instance the volume
    /// removed).
    pub fn add_volume(
        &mut self,
        volume_mm3: f64,
        ctx: &MeasureContext,
        label: Option<String>,
        definition_id: Option<Slug>,
    ) -> Result<u64, SceneError> {
        if !volume_mm3.is_finite() {
            return Err(SceneError::NonFinite);
        }
        let m = Measurement {
            id: 0,
            kind: MeasurementKind::Volume,
            label,
            definition_id,
            landmark_id: None,
            points: Vec::new(),
            value: volume_mm3,
            unit: MeasurementUnit::Mm3,
            mode: ctx.mode,
            phase: ctx.phase,
            topology_version: ctx.topology_version,
            tick: ctx.tick,
            stale: false,
        };
        self.push_measurement(m)
    }

    /// Removes a measurement; returns it.
    pub fn remove_measurement(&mut self, id: u64) -> Result<Measurement, SceneError> {
        let index = self
            .measurements
            .iter()
            .position(|m| m.id == id)
            .ok_or(SceneError::UnknownMeasurement(id))?;
        Ok(self.measurements.remove(index))
    }

    /// Marks one measurement as stale or current.
    pub fn set_measurement_stale(&mut self, id: u64, stale: bool) -> Result<(), SceneError> {
        let m = self
            .measurements
            .iter_mut()
            .find(|m| m.id == id)
            .ok_or(SceneError::UnknownMeasurement(id))?;
        m.stale = stale;
        Ok(())
    }

    /// Marks as stale the measurements taken on an older surface topology than `version`
    /// (the tissue they refer to may have changed). Returns how many changed state.
    pub fn mark_stale_before_topology(&mut self, version: u32) -> usize {
        let mut changed = 0;
        for m in &mut self.measurements {
            if !m.stale && m.topology_version < version {
                m.stale = true;
                changed += 1;
            }
        }
        changed
    }

    // ---- annotations -------------------------------------------------------------------------

    /// The annotations, by identifier.
    #[must_use]
    pub fn annotations(&self) -> &[Annotation] {
        &self.annotations
    }

    /// An annotation by identifier.
    #[must_use]
    pub fn annotation(&self, id: u64) -> Option<&Annotation> {
        self.annotations.iter().find(|a| a.id == id)
    }

    /// Adds an annotation anchored at `position` (case frame); `points` is the outline of a
    /// `region` (at least three points) and empty otherwise.
    pub fn add_annotation(
        &mut self,
        kind: AnnotationKind,
        label: String,
        text: Option<String>,
        position: Vec3,
        points: &[Vec3],
        ctx: &MeasureContext,
    ) -> Result<u64, SceneError> {
        if self.annotations.len() >= MAX_ANNOTATIONS {
            return Err(SceneError::TooManyAnnotations);
        }
        if !position.is_finite() || points.iter().any(|p| !p.is_finite()) {
            return Err(SceneError::NonFinite);
        }
        let annotation = Annotation {
            id: self.next_annotation_id,
            kind,
            label,
            text,
            position: position.to_array(),
            points: points.iter().map(|p| p.to_array()).collect(),
            mode: ctx.mode,
            phase: ctx.phase,
            topology_version: ctx.topology_version,
            tick: ctx.tick,
            visible: true,
        };
        annotation.validate()?;
        self.next_annotation_id += 1;
        let id = annotation.id;
        self.annotations.push(annotation);
        Ok(id)
    }

    fn update_annotation(
        &mut self,
        id: u64,
        change: impl FnOnce(&mut Annotation),
    ) -> Result<(), SceneError> {
        let slot = self
            .annotations
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or(SceneError::UnknownAnnotation(id))?;
        let mut updated = slot.clone();
        change(&mut updated);
        updated.validate()?;
        *slot = updated;
        Ok(())
    }

    /// Moves an annotation to another anchor of the case frame.
    pub fn move_annotation(
        &mut self,
        id: u64,
        position: Vec3,
        tick: u64,
    ) -> Result<(), SceneError> {
        if !position.is_finite() {
            return Err(SceneError::NonFinite);
        }
        self.update_annotation(id, |a| {
            a.position = position.to_array();
            a.tick = tick;
        })
    }

    /// Replaces the free text of an annotation.
    pub fn set_annotation_text(
        &mut self,
        id: u64,
        text: Option<String>,
        tick: u64,
    ) -> Result<(), SceneError> {
        self.update_annotation(id, |a| {
            a.text = text;
            a.tick = tick;
        })
    }

    /// Shows or hides an annotation.
    pub fn set_annotation_visible(
        &mut self,
        id: u64,
        visible: bool,
        tick: u64,
    ) -> Result<(), SceneError> {
        self.update_annotation(id, |a| {
            a.visible = visible;
            a.tick = tick;
        })
    }

    /// Removes an annotation; returns it.
    pub fn remove_annotation(&mut self, id: u64) -> Result<Annotation, SceneError> {
        let index = self
            .annotations
            .iter()
            .position(|a| a.id == id)
            .ok_or(SceneError::UnknownAnnotation(id))?;
        Ok(self.annotations.remove(index))
    }

    /// Where an annotation anchor is in the table frame now.
    #[must_use]
    pub fn annotation_table_position(&self, id: u64) -> Option<Vec3> {
        self.annotation(id)
            .map(|a| self.transform.case_to_table(Vec3::from_array(a.position)))
    }

    // ---- mode and tool -----------------------------------------------------------------------

    /// Current mode.
    #[must_use]
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Selected tool.
    #[must_use]
    pub fn tool(&self) -> Tool {
        self.tool
    }

    /// Whether the selected (destructive) tool is armed.
    #[must_use]
    pub fn tool_armed(&self) -> bool {
        self.tool_armed
    }

    /// The scene-dependent preconditions of `set_tool`: the template enables the tool
    /// (`tool_not_enabled`) and `retract`, `resect` and `incise` are only for rehearsal
    /// (`invalid_in_mode`).
    pub fn check_tool(&self, tool: Tool, case: &CaseData) -> Result<(), CommandRejectReason> {
        if !case.template().enables(tool) {
            return Err(CommandRejectReason::ToolNotEnabled);
        }
        let rehearsal_only = matches!(tool, Tool::Retract | Tool::Resect | Tool::Incise);
        if rehearsal_only && self.mode != Mode::Rehearsal {
            return Err(CommandRejectReason::InvalidInMode);
        }
        Ok(())
    }

    /// Selects a tool after [`Self::check_tool`]. The tool is left disarmed, also when it is
    /// the same one. Returns whether a tool was armed before (the runtime then writes the
    /// `tool_arming` record).
    pub fn set_tool(&mut self, tool: Tool, case: &CaseData) -> Result<bool, CommandRejectReason> {
        self.check_tool(tool, case)?;
        self.tool = tool;
        Ok(self.disarm())
    }

    /// Arms the selected tool if it is the destructive tool named (`tool_not_destructive`,
    /// `tool_mismatch`). Returns whether the state changed. Session and supervisor
    /// preconditions are the runtime's.
    pub fn arm(&mut self, tool: DestructiveTool) -> Result<bool, CommandRejectReason> {
        let Some(current) = self.tool.as_destructive() else {
            return Err(CommandRejectReason::ToolNotDestructive);
        };
        if current != tool {
            return Err(CommandRejectReason::ToolMismatch);
        }
        let changed = !self.tool_armed;
        self.tool_armed = true;
        Ok(changed)
    }

    /// Disarms; returns whether the tool was armed.
    pub fn disarm(&mut self) -> bool {
        std::mem::replace(&mut self.tool_armed, false)
    }

    /// `set_mode` as far as the scene is concerned (`specs/ws-protocol.md`, section 7.4).
    /// To `rehearsal`: the case needs a simulation region (`no_sim_region`) and the template
    /// must allow rehearsal (`rehearsal_not_allowed`); playback pauses at the rest phase. To
    /// `function`: the tool is disarmed and `retract`, `resect` or `incise` become `navigate`.
    /// The same mode changes nothing.
    pub fn set_mode(
        &mut self,
        mode: Mode,
        case: &CaseData,
    ) -> Result<ModeChange, CommandRejectReason> {
        let unchanged = ModeChange {
            changed: false,
            disarmed: false,
            tool_reset: false,
        };
        if mode == Mode::Rehearsal {
            let region = case.sim_region().ok_or(CommandRejectReason::NoSimRegion)?;
            if !case.template().rehearsal.allowed {
                return Err(CommandRejectReason::RehearsalNotAllowed);
            }
            if self.mode == mode {
                return Ok(unchanged);
            }
            self.player
                .seek_phase(f64::from(region.rest_phase_index()))
                .map_err(|_| CommandRejectReason::InternalError)?;
            self.player.set_playing(false);
            self.mode = mode;
            return Ok(ModeChange {
                changed: true,
                ..unchanged
            });
        }
        if self.mode == mode {
            return Ok(unchanged);
        }
        let disarmed = self.disarm();
        let tool_reset = matches!(self.tool, Tool::Retract | Tool::Resect | Tool::Incise);
        if tool_reset {
            self.tool = Tool::Navigate;
        }
        self.mode = mode;
        Ok(ModeChange {
            changed: true,
            disarmed,
            tool_reset,
        })
    }

    // ---- reset, snapshots, contract ------------------------------------------------------------

    /// `reset view`: default transform and no clip plane.
    pub fn reset_view(&mut self) {
        self.transform.reset();
        self.clip = None;
    }

    /// The scene part of `reset all`: `reset view`, no measurements or annotations, tool
    /// `navigate` (disarmed), mode `function`, playback running at phase 0 and speed 1.
    /// Identifiers keep increasing. Returns whether a tool was armed.
    pub fn reset_all(&mut self) -> bool {
        self.reset_view();
        self.measurements.clear();
        self.annotations.clear();
        self.tool = Tool::Navigate;
        self.mode = Mode::Function;
        self.player.reset();
        self.disarm()
    }

    /// What `snapshot save` keeps of the scene.
    #[must_use]
    pub fn snapshot(&self) -> SceneSnapshot {
        SceneSnapshot {
            transform: self.transform.current(),
            clip: self.clip,
            measurements: self.measurements.clone(),
            annotations: self.annotations.clone(),
        }
    }

    /// `snapshot restore`: makes the snapshot current and disarms. Measurement and annotation
    /// identifiers keep increasing after the restored ones. A snapshot whose scale no longer
    /// fits the limits, or that [`Self::to_pieces`] could not publish (more than 256
    /// measurements or annotations, identifiers not strictly increasing, a value outside its
    /// contract), is refused and nothing changes. Returns whether a tool was armed.
    pub fn restore(&mut self, snapshot: &SceneSnapshot) -> Result<bool, SceneError> {
        if snapshot.measurements.len() > MAX_MEASUREMENTS {
            return Err(SceneError::TooManyMeasurements);
        }
        if snapshot.annotations.len() > MAX_ANNOTATIONS {
            return Err(SceneError::TooManyAnnotations);
        }
        if !strictly_increasing(snapshot.measurements.iter().map(|m| m.id))
            || !strictly_increasing(snapshot.annotations.iter().map(|a| a.id))
        {
            return Err(SceneError::SnapshotIdentifiers);
        }
        for (i, m) in snapshot.measurements.iter().enumerate() {
            m.validate()
                .map_err(|e| e.at(&format!("measurements[{i}]")))?;
        }
        for (i, a) in snapshot.annotations.iter().enumerate() {
            a.validate()
                .map_err(|e| e.at(&format!("annotations[{i}]")))?;
        }
        if let Some(clip) = &snapshot.clip {
            clip.plane
                .to_contract()
                .validate()
                .map_err(|e| e.at("clip_plane"))?;
        }
        let mut transform = self.transform;
        transform.set(snapshot.transform)?;
        self.transform = transform;
        self.clip = snapshot.clip;
        self.measurements = snapshot.measurements.clone();
        self.annotations = snapshot.annotations.clone();
        let max_m = self.measurements.iter().map(|m| m.id).max().unwrap_or(0);
        let max_a = self.annotations.iter().map(|a| a.id).max().unwrap_or(0);
        self.next_measurement_id = self.next_measurement_id.max(max_m.saturating_add(1));
        self.next_annotation_id = self.next_annotation_id.max(max_a.saturating_add(1));
        Ok(self.disarm())
    }

    /// The pieces of `scene_state` owned by this crate, each checked against its contract.
    pub fn to_pieces(&self) -> Result<ScenePieces, ContractError> {
        let playback = self.player.playback_state()?;
        let model_transform = self.transform.to_contract();
        model_transform
            .validate()
            .map_err(|e| e.at("model_transform"))?;
        let clip_plane = self
            .clip
            .as_ref()
            .filter(|c| c.enabled)
            .map(|c| c.plane.to_contract());
        if let Some(plane) = &clip_plane {
            plane.validate().map_err(|e| e.at("clip_plane"))?;
        }
        for (i, m) in self.measurements.iter().enumerate() {
            m.validate()
                .map_err(|e| e.at(&format!("measurements[{i}]")))?;
        }
        for (i, a) in self.annotations.iter().enumerate() {
            a.validate()
                .map_err(|e| e.at(&format!("annotations[{i}]")))?;
        }
        Ok(ScenePieces {
            mode: self.mode,
            tool: self.tool,
            tool_armed: self.tool_armed,
            playback,
            model_transform,
            clip_plane,
            measurements: self.measurements.clone(),
            annotations: self.annotations.clone(),
        })
    }
}
