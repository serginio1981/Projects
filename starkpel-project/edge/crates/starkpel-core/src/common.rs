//! Definitions shared by several contracts (`contracts/jsonschema/common.schema.json`).
//!
//! Numeric conventions of the DTOs in this crate:
//!
//! - Positions, directions and quaternions are `f32` arrays ([`Vec3`], [`Quaternion`]): the
//!   edge pipeline computes in single precision and the contract says positions are converted
//!   to binary32 by consumers that work in `f32` (`specs/coordinate-frames.md`, section 1).
//! - Counters, ticks and times are `u64` and must fit in 2^53 - 1.
//! - Other scalars (measurement values, plan values, ratios) are `f64`.

use serde::{Deserialize, Serialize};

use crate::crypto::Sha256Hex;
use crate::error::{check, ContractError, Validate};
use crate::ids::{CaseId, Slug, UserId};
use crate::serde_util::{narrow, nullable};

/// A position or direction `[x, y, z]`, metres for positions.
pub type Vec3 = [f32; 3];

/// A rotation quaternion `[x, y, z, w]` (scalar last).
pub type Quaternion = [f32; 4];

str_enum! {
    /// Role of an account in the platform (`common.role`).
    pub enum Role {
        Surgeon => "surgeon",
        ImagingSpecialist => "imaging_specialist",
        CaseEngineer => "case_engineer",
        TenantAdmin => "tenant_admin",
        Device => "device",
        PlatformAdmin => "platform_admin",
    }
}

str_enum! {
    /// Role of a person who may take part in a rehearsal session (`common.session_user.role`).
    pub enum SessionRole {
        Surgeon => "surgeon",
        ImagingSpecialist => "imaging_specialist",
        CaseEngineer => "case_engineer",
        TenantAdmin => "tenant_admin",
    }
}

str_enum! {
    /// Interaction tool (`common.tool`).
    pub enum Tool {
        Navigate => "navigate",
        Clip => "clip",
        Measure => "measure",
        Annotate => "annotate",
        Retract => "retract",
        Resect => "resect",
        Incise => "incise",
    }
}

str_enum! {
    /// Tools that remove tissue and need explicit arming (`common.destructive_tool`).
    pub enum DestructiveTool {
        Resect => "resect",
        Incise => "incise",
    }
}

impl From<DestructiveTool> for Tool {
    fn from(tool: DestructiveTool) -> Tool {
        match tool {
            DestructiveTool::Resect => Tool::Resect,
            DestructiveTool::Incise => Tool::Incise,
        }
    }
}

impl Tool {
    /// The destructive counterpart of this tool, if it is one.
    #[must_use]
    pub const fn as_destructive(self) -> Option<DestructiveTool> {
        match self {
            Tool::Resect => Some(DestructiveTool::Resect),
            Tool::Incise => Some(DestructiveTool::Incise),
            _ => None,
        }
    }
}

str_enum! {
    /// Function mode (beating heart, 4D playback) or rehearsal mode (arrested, deformable).
    pub enum Mode {
        Function => "function",
        Rehearsal => "rehearsal",
    }
}

str_enum! {
    /// Simulation quality level.
    pub enum Quality {
        Low => "low",
        Medium => "medium",
        High => "high",
    }
}

str_enum! {
    /// State of the rehearsal session on the table.
    pub enum SessionState {
        None => "none",
        Authorized => "authorized",
        Active => "active",
    }
}

str_enum! {
    /// State of the safety supervisor.
    pub enum SupervisorState {
        Idle => "idle",
        Ready => "ready",
        Active => "active",
        Degraded => "degraded",
        Paused => "paused",
        Stopped => "stopped",
        Fault => "fault",
    }
}

str_enum! {
    /// Condition that explains the supervisor state.
    pub enum SupervisorReason {
        NoCaseLoaded => "no_case_loaded",
        NoSessionPermit => "no_session_permit",
        TrackingLost => "tracking_lost",
        StopAsserted => "stop_asserted",
        PeripheralLost => "peripheral_lost",
        UserRequest => "user_request",
        OperatorHandover => "operator_handover",
        LatencyBudgetExceeded => "latency_budget_exceeded",
        SimUnstable => "sim_unstable",
        IntegrityIncident => "integrity_incident",
        InternalError => "internal_error",
    }
}

/// A change of supervisor state, as carried by the WebSocket event `supervisor_transition` and
/// by the session-log record `supervisor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupervisorTransition {
    /// Tick of the change.
    pub tick: u64,
    /// Previous state.
    pub from: SupervisorState,
    /// New state.
    pub to: SupervisorState,
    /// Conditions that hold in the new state; no repeats.
    pub reasons: Vec<SupervisorReason>,
}

/// Checks a list of supervisor reasons: at most eleven, no repeats.
pub(crate) fn check_reasons(path: &str, reasons: &[SupervisorReason]) -> Result<(), ContractError> {
    check::max_items(path, reasons.len(), SupervisorReason::ALL.len())?;
    check::unique(path, reasons)
}

impl Validate for SupervisorTransition {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("tick", self.tick)?;
        check_reasons("reasons", &self.reasons)
    }
}

str_enum! {
    /// Coarse runtime state reported to the cloud and to the peripheral node.
    pub enum RuntimeState {
        Idle => "idle",
        SessionActive => "session_active",
        Paused => "paused",
        Fault => "fault",
    }
}

str_enum! {
    /// Why a destructive tool was armed or disarmed.
    pub enum ArmingCause {
        AuxLongPress => "aux_long_press",
        Command => "command",
        ToolChanged => "tool_changed",
        ModeChanged => "mode_changed",
        StopAsserted => "stop_asserted",
        PeripheralLost => "peripheral_lost",
        TrackingLost => "tracking_lost",
        ClutchReleasedTimeout => "clutch_released_timeout",
        OperatorChange => "operator_change",
        Reset => "reset",
        SessionEnd => "session_end",
    }
}

/// A destructive tool was armed or disarmed, as carried by the WebSocket event and the
/// session-log record `tool_arming`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolArming {
    /// Tick of the change.
    pub tick: u64,
    /// Tool concerned.
    pub tool: DestructiveTool,
    /// New arming state.
    pub armed: bool,
    /// What caused the change.
    pub cause: ArmingCause,
}

impl Validate for ToolArming {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("tick", self.tick)
    }
}

str_enum! {
    /// Why a runtime command was rejected.
    pub enum CommandRejectReason {
        NoCaseLoaded => "no_case_loaded",
        NoSession => "no_session",
        SessionActive => "session_active",
        NotAuthorized => "not_authorized",
        IdentityNotConfirmed => "identity_not_confirmed",
        NoOperator => "no_operator",
        CaseMismatch => "case_mismatch",
        UnauthorizedUser => "unauthorized_user",
        InvalidInMode => "invalid_in_mode",
        ToolNotEnabled => "tool_not_enabled",
        NoSimRegion => "no_sim_region",
        RehearsalNotAllowed => "rehearsal_not_allowed",
        OutOfRange => "out_of_range",
        NothingToUndo => "nothing_to_undo",
        UnknownSnapshot => "unknown_snapshot",
        AlreadyRecording => "already_recording",
        NotRecording => "not_recording",
        ToolNotDestructive => "tool_not_destructive",
        ToolMismatch => "tool_mismatch",
        SupervisorBlocked => "supervisor_blocked",
        UnknownRisk => "unknown_risk",
        AlreadySubmitted => "already_submitted",
        InternalError => "internal_error",
    }
}

str_enum! {
    /// Where a runtime command came from.
    pub enum CommandOrigin {
        Ws => "ws",
        Script => "script",
        Replay => "replay",
        Local => "local",
        Pedal => "pedal",
    }
}

str_enum! {
    /// Outcome of evaluating a runtime command.
    pub enum CommandStatus {
        Applied => "applied",
        Rejected => "rejected",
    }
}

str_enum! {
    /// Why a session ended.
    pub enum SessionEndReason {
        Completed => "completed",
        Shutdown => "shutdown",
        Fault => "fault",
    }
}

str_enum! {
    /// Software release channel.
    pub enum Channel {
        Stable => "stable",
        Beta => "beta",
        Dev => "dev",
    }
}

str_enum! {
    /// A pair of states used by warnings and alarms.
    pub enum RaisedCleared {
        Raised => "raised",
        Cleared => "cleared",
    }
}

str_enum! {
    /// What happened to an annotation or a measurement.
    pub enum ChangeAction {
        Created => "created",
        Updated => "updated",
        Deleted => "deleted",
    }
}

str_enum! {
    /// Severity of a warning or an alarm.
    pub enum Severity {
        Info => "info",
        Warning => "warning",
        Critical => "critical",
    }
}

str_enum! {
    /// Stage of the latency pipeline.
    pub enum LatencyStage {
        CaptureToIngress => "capture_to_ingress",
        IngressToGesture => "ingress_to_gesture",
        GestureToSimStepEnd => "gesture_to_sim_step_end",
        SimStepEndToFrameEmit => "sim_step_end_to_frame_emit",
        IngressToFrameEmit => "ingress_to_frame_emit",
        CaptureToFrameEmit => "capture_to_frame_emit",
        SimStep => "sim_step",
    }
}

/// Largest latency duration a contract can carry, in microseconds (one hour).
pub const MAX_DURATION_US: u64 = 3_600_000_000;

/// A person authorized for a session (`common.session_user`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionUser {
    /// Opaque identifier.
    pub user_id: UserId,
    /// Role in the session.
    pub role: SessionRole,
}

/// A plane as carried by the contracts: a point and a unit normal (`common.plane`).
///
/// See [`crate::math::Plane3`] for the geometric type.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plane {
    /// A point of the plane.
    #[serde(deserialize_with = "narrow::vec3")]
    pub point: Vec3,
    /// Unit normal (tolerance 1e-3).
    #[serde(deserialize_with = "narrow::vec3")]
    pub normal: Vec3,
}

impl Validate for Plane {
    fn validate(&self) -> Result<(), ContractError> {
        check::vec3("point", &self.point)?;
        check::vec3("normal", &self.normal)
    }
}

/// Similarity transform as carried by the contracts (`common.transform`):
/// `p' = translation + rotate(rotation, scale * p)`.
///
/// See [`crate::math::Similarity`] for the geometric type.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transform {
    /// Translation in metres.
    #[serde(deserialize_with = "narrow::vec3")]
    pub translation: Vec3,
    /// Rotation quaternion `[x, y, z, w]`.
    #[serde(deserialize_with = "narrow::quaternion")]
    pub rotation: Quaternion,
    /// Uniform scale factor, in (0, 1000].
    #[serde(deserialize_with = "narrow::scale")]
    pub scale: f32,
}

impl Transform {
    /// Default model transform when the template defines no default view: the model floats
    /// 15 cm above the table (provisional design value of the contract).
    pub const DEFAULT_MODEL: Transform = Transform {
        translation: [0.0, 0.15, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: 1.0,
    };
}

impl Validate for Transform {
    fn validate(&self) -> Result<(), ContractError> {
        check::vec3("translation", &self.translation)?;
        check::quat("rotation", &self.rotation)?;
        check::num_range_excl_min("scale", f64::from(self.scale), 0.0, 1000.0)
    }
}

/// Largest `case_version` (2^31 - 1).
pub const MAX_CASE_VERSION: u32 = 2_147_483_647;

/// Exact version of a case: identifier, version and manifest hash (`common.case_ref`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseRef {
    /// Case identifier.
    pub case_id: CaseId,
    /// Case version, 1..=2^31-1.
    pub case_version: u32,
    /// SHA-256 of the exact bytes of `manifest.json`.
    pub manifest_sha256: Sha256Hex,
}

pub(crate) fn check_case_version(path: &str, v: u32) -> Result<(), ContractError> {
    check::int_range(path, u64::from(v), 1, u64::from(MAX_CASE_VERSION))
}

impl Validate for CaseRef {
    fn validate(&self) -> Result<(), ContractError> {
        check_case_version("case_version", self.case_version)
    }
}

/// Summary of one latency histogram (`common.latency_stage_summary`). Durations in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LatencyStageSummary {
    /// Stage measured.
    pub stage: LatencyStage,
    /// Number of samples (at least 1: a stage without samples is omitted).
    pub count: u64,
    /// Minimum.
    pub min_us: u64,
    /// Mean.
    pub mean_us: u64,
    /// Median.
    pub p50_us: u64,
    /// 95th percentile.
    pub p95_us: u64,
    /// 99th percentile.
    pub p99_us: u64,
    /// Maximum.
    pub max_us: u64,
}

impl Validate for LatencyStageSummary {
    fn validate(&self) -> Result<(), ContractError> {
        check::int_range("count", self.count, 1, crate::error::MAX_SAFE_INTEGER)?;
        for (name, v) in [
            ("min_us", self.min_us),
            ("mean_us", self.mean_us),
            ("p50_us", self.p50_us),
            ("p95_us", self.p95_us),
            ("p99_us", self.p99_us),
            ("max_us", self.max_us),
        ] {
            check::int_range(name, v, 0, MAX_DURATION_US)?;
        }
        Ok(())
    }
}

/// Latency design targets (`common.latency_targets`), microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LatencyTargets {
    /// Target for the runtime software span (ingress to frame emit), p95.
    pub runtime_p95_us: u64,
    /// Target for the end-to-end span (motion to photon), p95.
    pub end_to_end_p95_us: u64,
}

impl LatencyTargets {
    /// Provisional design targets of the project brief: 10 ms and 80 ms (p95). Not validated
    /// with hardware or users.
    pub const PROVISIONAL: LatencyTargets = LatencyTargets {
        runtime_p95_us: 10_000,
        end_to_end_p95_us: 80_000,
    };
}

impl Validate for LatencyTargets {
    fn validate(&self) -> Result<(), ContractError> {
        check::int_range("runtime_p95_us", self.runtime_p95_us, 0, MAX_DURATION_US)?;
        check::int_range(
            "end_to_end_p95_us",
            self.end_to_end_p95_us,
            0,
            MAX_DURATION_US,
        )
    }
}

/// Checks a `common.phase_position` value.
pub(crate) fn check_phase(path: &str, phase: f64) -> Result<(), ContractError> {
    check::num_range(path, phase, 0.0, 65_535.0)
}

str_enum! {
    /// Kind of measurement.
    pub enum MeasurementKind {
        Distance => "distance",
        WallThickness => "wall_thickness",
        DistanceToLandmark => "distance_to_landmark",
        Volume => "volume",
    }
}

str_enum! {
    /// Unit of a measurement value.
    pub enum MeasurementUnit {
        Mm => "mm",
        Mm3 => "mm3",
    }
}

/// A measurement (`common.measurement`). Points are in the case frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Measurement {
    /// Identifier within the session.
    pub id: u64,
    /// What is measured.
    pub kind: MeasurementKind,
    /// Free label (no patient identifiers).
    #[serde(deserialize_with = "nullable")]
    pub label: Option<String>,
    /// Measurement definition of the procedure template this one fulfils, if any.
    #[serde(deserialize_with = "nullable")]
    pub definition_id: Option<Slug>,
    /// Landmark measured against; present exactly for `distance_to_landmark`.
    #[serde(deserialize_with = "nullable")]
    pub landmark_id: Option<Slug>,
    /// End points: two for lengths, none for volumes.
    #[serde(deserialize_with = "narrow::vec3_list")]
    pub points: Vec<Vec3>,
    /// Value in `unit`.
    pub value: f64,
    /// `mm` for lengths, `mm3` for volumes.
    pub unit: MeasurementUnit,
    /// Mode in which it was taken.
    pub mode: Mode,
    /// Phase position at which it was taken.
    pub phase: f64,
    /// Surface topology version it refers to.
    pub topology_version: u32,
    /// Tick at which it was taken.
    pub tick: u64,
    /// True when the geometry changed after the measurement was taken.
    pub stale: bool,
}

impl Validate for Measurement {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("id", self.id)?;
        check::opt_str_len("label", &self.label, 1, 80)?;
        for (i, p) in self.points.iter().enumerate() {
            check::vec3(&format!("points[{i}]"), p)?;
        }
        check::num_range("value", self.value, 0.0, 1.0e12)?;
        check_phase("phase", self.phase)?;
        check::u53("tick", self.tick)?;
        if self.kind == MeasurementKind::Volume {
            check::ensure(
                self.unit == MeasurementUnit::Mm3,
                "unit",
                "a volume is in mm3",
            )?;
            check::ensure(self.points.is_empty(), "points", "a volume has no points")?;
        } else {
            check::ensure(
                self.unit == MeasurementUnit::Mm,
                "unit",
                "a length is in mm",
            )?;
            check::ensure(
                self.points.len() == 2,
                "points",
                "a length has exactly two points",
            )?;
        }
        check::ensure(
            (self.kind == MeasurementKind::DistanceToLandmark) == self.landmark_id.is_some(),
            "landmark_id",
            "present exactly when kind is distance_to_landmark",
        )
    }
}

str_enum! {
    /// Kind of annotation.
    pub enum AnnotationKind {
        Marker => "marker",
        Finding => "finding",
        Region => "region",
    }
}

/// An annotation (`common.annotation`). Positions are in the case frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Annotation {
    /// Identifier within the session.
    pub id: u64,
    /// Kind.
    pub kind: AnnotationKind,
    /// Label (no patient identifiers).
    pub label: String,
    /// Free text.
    #[serde(deserialize_with = "nullable")]
    pub text: Option<String>,
    /// Anchor position.
    #[serde(deserialize_with = "narrow::vec3")]
    pub position: Vec3,
    /// Outline of a `region` (at least three points); empty for the other kinds.
    #[serde(deserialize_with = "narrow::vec3_list")]
    pub points: Vec<Vec3>,
    /// Mode in which it was created.
    pub mode: Mode,
    /// Phase position at which it was created.
    pub phase: f64,
    /// Surface topology version it refers to.
    pub topology_version: u32,
    /// Tick at which it was created or last updated.
    pub tick: u64,
    /// Whether it is shown.
    pub visible: bool,
}

impl Validate for Annotation {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("id", self.id)?;
        check::str_len("label", &self.label, 1, 80)?;
        check::opt_str_len("text", &self.text, 1, 500)?;
        check::vec3("position", &self.position)?;
        check::max_items("points", self.points.len(), 512)?;
        for (i, p) in self.points.iter().enumerate() {
            check::vec3(&format!("points[{i}]"), p)?;
        }
        check_phase("phase", self.phase)?;
        check::u53("tick", self.tick)?;
        if self.kind == AnnotationKind::Region {
            check::min_items("points", self.points.len(), 3)
        } else {
            check::ensure(self.points.is_empty(), "points", "only a region has points")
        }
    }
}

str_enum! {
    /// Code of a warning shown to the team.
    pub enum WarningCode {
        TrackingLost => "tracking_lost",
        PeripheralLost => "peripheral_lost",
        StopAsserted => "stop_asserted",
        LatencyBudgetExceeded => "latency_budget_exceeded",
        QualityDegraded => "quality_degraded",
        SimUnstable => "sim_unstable",
        LandmarkMarginViolated => "landmark_margin_violated",
        ResidualThicknessBelowThreshold => "residual_thickness_below_threshold",
        ToolDisarmed => "tool_disarmed",
        StorageLow => "storage_low",
        IntegrityIncident => "integrity_incident",
    }
}

/// An active warning (`common.warning`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Warning {
    /// Code.
    pub code: WarningCode,
    /// Severity.
    pub severity: Severity,
    /// Message for the log (English).
    pub message: String,
    /// What the warning is about (for example a landmark id).
    #[serde(deserialize_with = "nullable")]
    pub subject: Option<Slug>,
    /// Tick since which it is active.
    pub since_tick: u64,
}

impl Validate for Warning {
    fn validate(&self) -> Result<(), ContractError> {
        check::str_len("message", &self.message, 1, 200)?;
        check::u53("since_tick", self.since_tick)
    }
}

str_enum! {
    /// Kind of risk event.
    pub enum RiskKind {
        Perforation => "perforation",
        HardLimitViolated => "hard_limit_violated",
    }
}

str_enum! {
    /// Severity of a risk event.
    pub enum RiskSeverity {
        Low => "low",
        Medium => "medium",
        High => "high",
    }
}

/// Where a risk event happened: a sphere in the case frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskRegion {
    /// Centre.
    #[serde(deserialize_with = "narrow::vec3")]
    pub center: Vec3,
    /// Radius in metres, in (0, 10].
    #[serde(deserialize_with = "narrow::radius_m")]
    pub radius_m: f32,
}

/// A risk event that needs explicit acknowledgement (`common.risk_event`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskEvent {
    /// Identifier within the session, from 1.
    pub risk_id: u64,
    /// Kind.
    pub kind: RiskKind,
    /// Severity.
    pub severity: RiskSeverity,
    /// Tick at which it was detected.
    pub tick: u64,
    /// Tool that caused it.
    pub tool: DestructiveTool,
    /// Zone to highlight.
    pub region: RiskRegion,
    /// Landmark violated; present exactly for `hard_limit_violated`.
    #[serde(deserialize_with = "nullable")]
    pub landmark_id: Option<Slug>,
}

impl Validate for RiskEvent {
    fn validate(&self) -> Result<(), ContractError> {
        check::int_range("risk_id", self.risk_id, 1, crate::error::MAX_SAFE_INTEGER)?;
        check::u53("tick", self.tick)?;
        check::vec3("region.center", &self.region.center)?;
        check::num_range_excl_min(
            "region.radius_m",
            f64::from(self.region.radius_m),
            0.0,
            10.0,
        )?;
        check::ensure(
            (self.kind == RiskKind::HardLimitViolated) == self.landmark_id.is_some(),
            "landmark_id",
            "present exactly when kind is hard_limit_violated",
        )
    }
}

str_enum! {
    /// Which plan form is submitted.
    pub enum PlanStage {
        Baseline => "baseline",
        Final => "final",
    }
}

/// The minimal plan form (`common.plan`), used to measure whether the rehearsal changed the plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// True when the team skipped the form; every other member is then `None`.
    pub skipped: bool,
    /// Planned approach.
    #[serde(deserialize_with = "nullable")]
    pub approach: Option<String>,
    /// Planned resection depth, mm.
    #[serde(deserialize_with = "nullable")]
    pub depth_mm: Option<f64>,
    /// Planned resection length, mm.
    #[serde(deserialize_with = "nullable")]
    pub length_mm: Option<f64>,
    /// Planned resection width, mm.
    #[serde(deserialize_with = "nullable")]
    pub width_mm: Option<f64>,
    /// Whether the plan changed with respect to the baseline (final form only).
    #[serde(deserialize_with = "nullable")]
    pub changed: Option<bool>,
}

impl Plan {
    /// A skipped form.
    pub const SKIPPED: Plan = Plan {
        skipped: true,
        approach: None,
        depth_mm: None,
        length_mm: None,
        width_mm: None,
        changed: None,
    };

    /// Checks the form and the rules that depend on the stage: a baseline form never carries
    /// `changed`; a final form that was not skipped always does.
    pub fn validate_for_stage(&self, stage: PlanStage) -> Result<(), ContractError> {
        self.validate()?;
        match stage {
            PlanStage::Baseline => check::ensure(
                self.changed.is_none(),
                "changed",
                "must be null in a baseline plan",
            ),
            PlanStage::Final => check::ensure(
                self.skipped || self.changed.is_some(),
                "changed",
                "must be true or false in a final plan that was not skipped",
            ),
        }
    }
}

impl Validate for Plan {
    fn validate(&self) -> Result<(), ContractError> {
        check::opt_str_len("approach", &self.approach, 1, 80)?;
        for (name, v) in [
            ("depth_mm", self.depth_mm),
            ("length_mm", self.length_mm),
            ("width_mm", self.width_mm),
        ] {
            if let Some(v) = v {
                check::num_range(name, v, 0.0, 1000.0)?;
            }
        }
        if self.skipped {
            let empty = self.approach.is_none()
                && self.depth_mm.is_none()
                && self.length_mm.is_none()
                && self.width_mm.is_none()
                && self.changed.is_none();
            check::ensure(empty, "skipped", "a skipped plan carries no values")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enums_use_the_contract_spelling() {
        assert_eq!(serde_json::to_string(&Tool::Resect).unwrap(), "\"resect\"");
        assert_eq!(
            serde_json::from_str::<SupervisorReason>("\"latency_budget_exceeded\"").unwrap(),
            SupervisorReason::LatencyBudgetExceeded
        );
        assert!(serde_json::from_str::<Tool>("\"Resect\"").is_err());
        assert!(serde_json::from_str::<SessionRole>("\"device\"").is_err());
        assert_eq!(Tool::ALL.len(), 7);
        assert_eq!(CommandRejectReason::ALL.len(), 23);
        assert_eq!(SupervisorReason::ALL.len(), 11);
        assert_eq!(ArmingCause::ALL.len(), 11);
        assert_eq!(LatencyStage::ALL.len(), 7);
        assert_eq!(WarningCode::ALL.len(), 11);
        assert_eq!(Quality::High.to_string(), "high");
        for tool in Tool::ALL {
            let text = serde_json::to_string(tool).unwrap();
            assert_eq!(text, format!("\"{}\"", tool.as_str()));
            assert_eq!(&serde_json::from_str::<Tool>(&text).unwrap(), tool);
        }
        assert_eq!(Tool::Incise.as_destructive(), Some(DestructiveTool::Incise));
        assert_eq!(Tool::Retract.as_destructive(), None);
        assert_eq!(Tool::from(DestructiveTool::Resect), Tool::Resect);
    }

    #[test]
    fn plan_rules_depend_on_the_stage() {
        let filled = Plan {
            skipped: false,
            approach: Some("transaortic".into()),
            depth_mm: Some(12.0),
            length_mm: Some(35.0),
            width_mm: Some(20.0),
            changed: None,
        };
        assert!(filled.validate_for_stage(PlanStage::Baseline).is_ok());
        assert!(filled.validate_for_stage(PlanStage::Final).is_err());
        let final_plan = Plan {
            changed: Some(true),
            ..filled.clone()
        };
        assert!(final_plan.validate_for_stage(PlanStage::Final).is_ok());
        assert!(final_plan.validate_for_stage(PlanStage::Baseline).is_err());
        assert!(Plan::SKIPPED.validate_for_stage(PlanStage::Final).is_ok());
        assert!(Plan::SKIPPED
            .validate_for_stage(PlanStage::Baseline)
            .is_ok());
        let skipped_with_value = Plan {
            depth_mm: Some(1.0),
            ..Plan::SKIPPED
        };
        assert!(skipped_with_value.validate().is_err());
        let too_deep = Plan {
            depth_mm: Some(1000.5),
            ..filled
        };
        assert!(too_deep.validate().is_err());
    }

    #[test]
    fn transform_and_case_ref_ranges() {
        assert!(Transform::DEFAULT_MODEL.validate().is_ok());
        let zero_scale = Transform {
            scale: 0.0,
            ..Transform::DEFAULT_MODEL
        };
        assert!(zero_scale.validate().is_err());
        let nan = Transform {
            translation: [f32::NAN, 0.0, 0.0],
            ..Transform::DEFAULT_MODEL
        };
        assert!(nan.validate().is_err());
        assert!(LatencyTargets::PROVISIONAL.validate().is_ok());
    }
}
