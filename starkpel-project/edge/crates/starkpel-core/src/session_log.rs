//! Session log: record types and SHA-256 chain (`session-log-record.schema.json`,
//! `specs/session-log.md`).
//!
//! Everything here is a pure function of bytes: no file is opened. [`ChainWriter`] produces
//! the lines to append; [`ChainVerifier`], [`verify_chain`] and [`verify_log_bytes`] apply the
//! verification procedure of section 7 of the specification and return the same result
//! fields as the contract vectors.

use std::collections::BTreeMap;

use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::command::RuntimeCommand;
use crate::common::{
    Annotation, CaseRef, ChangeAction, CommandOrigin, CommandRejectReason, CommandStatus,
    Measurement, Mode, Plan, PlanStage, Quality, RiskEvent, SessionEndReason, SessionUser,
    SupervisorTransition, Tool, ToolArming,
};
use crate::crypto::Sha256Hex;
use crate::error::{check, ContractError, Validate};
use crate::gesture_event::GestureEvent;
use crate::hand::HandFrame;
use crate::ids::{DeviceId, Semver, SessionId, Slug, TargetTriple, TenantId, TicketId, UserId};
use crate::peripheral::{PeripheralInputs, PeripheralSource};
use crate::serde_util::{nullable, ConstBool, ConstU32};
use crate::strict_json;
use crate::time::Timestamp;
use crate::MAX_SAFE_INTEGER;

/// Largest line of a session log, in bytes, without the line feed.
pub const MAX_LINE_BYTES: usize = 1_048_576;

/// `prev` of record 0: 64 zeros.
pub const GENESIS_PREV: Sha256Hex = Sha256Hex::ZERO;

// ---------------------------------------------------------------------------------------------
// Record contents
// ---------------------------------------------------------------------------------------------

str_enum! {
    /// The sixteen record kinds of log format 1.
    pub enum RecordKind {
        SessionStart => "session_start",
        InputHands => "input_hands",
        InputPeripheral => "input_peripheral",
        Command => "command",
        SimConfig => "sim_config",
        GestureEvent => "gesture_event",
        Supervisor => "supervisor",
        StateHash => "state_hash",
        Metric => "metric",
        Annotation => "annotation",
        Measurement => "measurement",
        OperatorChange => "operator_change",
        ToolArming => "tool_arming",
        RiskEvent => "risk_event",
        RiskAck => "risk_ack",
        SessionEnd => "session_end",
    }
}

impl RecordKind {
    /// Whether a replayer injects this record again (input) instead of recomputing it
    /// (derived). `session_start` configures the replay; `session_end` is neither.
    #[must_use]
    pub const fn is_input(self) -> bool {
        matches!(
            self,
            RecordKind::SessionStart
                | RecordKind::InputHands
                | RecordKind::InputPeripheral
                | RecordKind::Command
                | RecordKind::SimConfig
        )
    }
}

/// Program that wrote the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeInfo {
    /// Program name, 1 to 64 characters.
    pub name: String,
    /// Program version.
    pub version: Semver,
    /// Build target; state hashes are only reproducible on the same one.
    pub target: TargetTriple,
}

impl Validate for RuntimeInfo {
    fn validate(&self) -> Result<(), ContractError> {
        check::str_len("name", &self.name, 1, 64)
    }
}

/// Identity of the table when it is enrolled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogDevice {
    /// Tenant.
    pub tenant_id: TenantId,
    /// Device.
    pub device_id: DeviceId,
}

/// Simulation settings in force.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimSettings {
    /// Quality level.
    pub quality: Quality,
    /// Solver substeps per fixed step, 1 to 1024.
    pub substeps: u32,
}

impl Validate for SimSettings {
    fn validate(&self) -> Result<(), ContractError> {
        check::int_range("substeps", self.substeps.into(), 1, 1024)
    }
}

/// `data` of `session_start`: the header of the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionStart {
    /// Always 1.
    pub log_format: ConstU32<1>,
    /// Session identifier.
    pub session_id: SessionId,
    /// Wall-clock start.
    pub started_at: Timestamp,
    /// Program that writes the log.
    pub runtime: RuntimeInfo,
    /// Enrolled identity of the table, if any.
    #[serde(deserialize_with = "nullable")]
    pub device: Option<LogDevice>,
    /// Fixed steps per second, 1 to 1000.
    pub tick_rate_hz: u32,
    /// Value of the step counter when the session started.
    pub start_tick: u64,
    /// Initial simulation settings.
    pub sim: SimSettings,
    /// Initial mode.
    pub mode: Mode,
    /// Initial tool.
    pub tool: Tool,
    /// Exact case version.
    pub case: CaseRef,
    /// Whether the bundle signature was verified.
    pub case_signature_verified: bool,
    /// Always true: a session cannot start otherwise.
    pub case_identity_confirmed: ConstBool<true>,
    /// Source of the hand frames.
    pub hands_source: Slug,
    /// Source of the peripheral state.
    pub peripheral_source: PeripheralSource,
    /// Initial operator.
    pub operator: UserId,
    /// People who may operate, 1 to 16.
    pub authorized_users: Vec<SessionUser>,
    /// Ticket that granted the permit, if any.
    #[serde(deserialize_with = "nullable")]
    pub ticket_id: Option<TicketId>,
    /// Scope note of the ticket.
    #[serde(deserialize_with = "nullable")]
    pub scope_note: Option<String>,
}

impl Validate for SessionStart {
    fn validate(&self) -> Result<(), ContractError> {
        check::nested("runtime", &self.runtime)?;
        check::int_range("tick_rate_hz", self.tick_rate_hz.into(), 1, 1000)?;
        check::u53("start_tick", self.start_tick)?;
        check::nested("sim", &self.sim)?;
        check::nested("case", &self.case)?;
        check::min_items("authorized_users", self.authorized_users.len(), 1)?;
        check::max_items("authorized_users", self.authorized_users.len(), 16)?;
        if let Some(note) = &self.scope_note {
            check::str_len("scope_note", note, 0, 1000)?;
        }
        Ok(())
    }
}

/// `data` of `input_hands`: a hand frame as consumed, before filtering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputHands {
    /// Value of the step counter when the frame was applied.
    pub tick: u64,
    /// The frame, with `t_capture_ns` on the runtime clock.
    pub frame: HandFrame,
}

/// `data` of `input_peripheral`: effective peripheral inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputPeripheral {
    /// Value of the step counter when the inputs were applied.
    pub tick: u64,
    /// The inputs.
    pub inputs: PeripheralInputs,
}

/// `data` of `command`: a command and how it was evaluated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRecord {
    /// Value of the step counter when the command was evaluated.
    pub tick: u64,
    /// Where it came from.
    pub origin: CommandOrigin,
    /// The command.
    pub command: RuntimeCommand,
    /// Applied or rejected.
    pub status: CommandStatus,
    /// Why it was rejected; present exactly when rejected.
    #[serde(deserialize_with = "nullable")]
    pub reason: Option<CommandRejectReason>,
}

str_enum! {
    /// Why the simulation settings changed during a session.
    pub enum SimConfigCause {
        Shadow => "shadow",
        LatencyDegrade => "latency_degrade",
        LatencyRestore => "latency_restore",
        Local => "local",
    }
}

/// `data` of `sim_config`: a change of simulation settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimConfig {
    /// Step at which the change applies.
    pub tick: u64,
    /// New quality level.
    pub quality: Quality,
    /// New substeps, 1 to 1024.
    pub substeps: u32,
    /// Why it changed.
    pub cause: SimConfigCause,
}

/// `data` of `gesture_event`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GestureRecord {
    /// The gesture event.
    pub event: GestureEvent,
}

/// `data` of `state_hash`: hash of the simulation state after `tick` steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateHash {
    /// Steps completed.
    pub tick: u64,
    /// SHA-256 of positions and removed-tetrahedra bitmap (see [`state_sha256`]).
    pub sha256: Sha256Hex,
    /// Particles hashed.
    pub particle_count: u32,
    /// Tetrahedra covered by the bitmap.
    pub tet_count: u32,
    /// Tetrahedra removed.
    pub removed_tet_count: u32,
    /// Surface topology version.
    pub topology_version: u32,
}

str_enum! {
    /// Unit of a numeric metric sample.
    pub enum MetricUnit {
        M => "m",
        Mm => "mm",
        Mm3 => "mm3",
        S => "s",
        Ms => "ms",
        Us => "us",
        Deg => "deg",
        Ratio => "ratio",
        Count => "count",
    }
}

/// A numeric sample (`metric_sample`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricSample {
    /// Step of the sample.
    pub tick: u64,
    /// Dotted lowercase name, for example `pointing.error_norm`.
    pub name: String,
    /// Value, in [-1e15, 1e15].
    pub value: f64,
    /// Unit.
    pub unit: MetricUnit,
    /// Free scalar attributes (extension point; no personal data): at most 32, values are
    /// strings of at most 200 characters, numbers, booleans or null.
    pub attrs: BTreeMap<String, serde_json::Value>,
}

/// `^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*){0,5}$`, at most 96 characters.
fn is_metric_name(name: &str) -> bool {
    if name.len() > 96 {
        return false;
    }
    let mut segments = 0usize;
    for segment in name.split('.') {
        segments += 1;
        let bytes = segment.as_bytes();
        let ok = bytes.first().is_some_and(u8::is_ascii_lowercase)
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_');
        if !ok {
            return false;
        }
    }
    segments <= 6
}

impl Validate for MetricSample {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("tick", self.tick)?;
        check::ensure(
            is_metric_name(&self.name),
            "name",
            "must be a dotted lowercase name",
        )?;
        check::ensure(
            PlanMetricName::ALL.iter().all(|n| n.as_str() != self.name),
            "name",
            "plan_baseline and plan_final are reserved for plan forms",
        )?;
        check::num_range("value", self.value, -1.0e15, 1.0e15)?;
        check::max_items("attrs", self.attrs.len(), 32)?;
        for (key, value) in &self.attrs {
            let path = format!("attrs.{key}");
            check::ensure(check::snake_name(key, 47), &path, "invalid attribute name")?;
            match value {
                serde_json::Value::String(s) => check::str_len(&path, s, 0, 200)?,
                serde_json::Value::Null
                | serde_json::Value::Bool(_)
                | serde_json::Value::Number(_) => {}
                serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
                    return check::fail(&path, "attribute values are scalars");
                }
            }
        }
        Ok(())
    }
}

str_enum! {
    /// Reserved metric names of the plan forms.
    pub enum PlanMetricName {
        PlanBaseline => "plan_baseline",
        PlanFinal => "plan_final",
    }
}

impl PlanMetricName {
    /// The plan stage this name records.
    #[must_use]
    pub const fn stage(self) -> PlanStage {
        match self {
            PlanMetricName::PlanBaseline => PlanStage::Baseline,
            PlanMetricName::PlanFinal => PlanStage::Final,
        }
    }

    /// The reserved name for a plan stage.
    #[must_use]
    pub const fn for_stage(stage: PlanStage) -> PlanMetricName {
        match stage {
            PlanStage::Baseline => PlanMetricName::PlanBaseline,
            PlanStage::Final => PlanMetricName::PlanFinal,
        }
    }
}

/// A plan form (`metric_plan`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricPlan {
    /// Step at which the form was submitted.
    pub tick: u64,
    /// `plan_baseline` or `plan_final`.
    pub name: PlanMetricName,
    /// Who submitted it.
    pub operator: UserId,
    /// The form.
    pub plan: Plan,
}

impl Validate for MetricPlan {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("tick", self.tick)?;
        self.plan
            .validate_for_stage(self.name.stage())
            .map_err(|e| e.at("plan"))
    }
}

/// `data` of `metric`: a numeric sample or a plan form, told apart by `name`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Metric {
    /// Plan form (reserved names).
    Plan(MetricPlan),
    /// Numeric sample.
    Sample(MetricSample),
}

impl Validate for Metric {
    fn validate(&self) -> Result<(), ContractError> {
        match self {
            Metric::Plan(plan) => plan.validate(),
            Metric::Sample(sample) => sample.validate(),
        }
    }
}

/// `data` of `annotation`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnnotationRecord {
    /// Step of the change.
    pub tick: u64,
    /// Created, updated or deleted.
    pub action: ChangeAction,
    /// The annotation after the change (as it was, for `deleted`).
    pub annotation: Annotation,
}

/// `data` of `measurement`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeasurementRecord {
    /// Step of the change.
    pub tick: u64,
    /// Created, updated or deleted.
    pub action: ChangeAction,
    /// The measurement after the change (as it was, for `deleted`).
    pub measurement: Measurement,
}

/// `data` of `operator_change`: a handover during the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorChange {
    /// Step of the handover.
    pub tick: u64,
    /// Previous operator.
    pub from: UserId,
    /// New operator.
    pub to: UserId,
}

/// `data` of `risk_event`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskRecord {
    /// The risk event.
    pub risk: RiskEvent,
}

/// `data` of `risk_ack`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskAck {
    /// Step of the acknowledgement.
    pub tick: u64,
    /// Risk acknowledged, from 1.
    pub risk_id: u64,
    /// Operator who acknowledged it.
    pub acknowledged_by: UserId,
}

/// `data` of `session_end`: orderly close.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionEnd {
    /// Step at which the session ended.
    pub tick: u64,
    /// Why it ended.
    pub reason: SessionEndReason,
    /// Wall-clock end.
    pub ended_at: Timestamp,
    /// Number of records of the log, this one included (its `seq` + 1).
    pub record_count: u64,
    /// Final simulation state hash; `None` without a deformable region.
    #[serde(deserialize_with = "nullable")]
    pub final_state_sha256: Option<Sha256Hex>,
}

/// Kind and content of a record.
#[derive(Debug, Clone, PartialEq)]
pub enum LogBody {
    /// Header of the log.
    SessionStart(Box<SessionStart>),
    /// A hand frame as consumed.
    InputHands(InputHands),
    /// Effective peripheral inputs.
    InputPeripheral(InputPeripheral),
    /// A command and its outcome.
    Command(CommandRecord),
    /// A change of simulation settings.
    SimConfig(SimConfig),
    /// A gesture event.
    GestureEvent(GestureRecord),
    /// A supervisor transition.
    Supervisor(SupervisorTransition),
    /// A simulation state hash.
    StateHash(StateHash),
    /// A numeric sample or a plan form.
    Metric(Metric),
    /// An annotation change.
    Annotation(AnnotationRecord),
    /// A measurement change.
    Measurement(MeasurementRecord),
    /// An operator handover.
    OperatorChange(OperatorChange),
    /// A destructive tool armed or disarmed.
    ToolArming(ToolArming),
    /// A risk event.
    RiskEvent(RiskRecord),
    /// A risk acknowledgement.
    RiskAck(RiskAck),
    /// Orderly close.
    SessionEnd(SessionEnd),
}

impl LogBody {
    /// The `kind` member of the record.
    #[must_use]
    pub const fn kind(&self) -> RecordKind {
        match self {
            LogBody::SessionStart(_) => RecordKind::SessionStart,
            LogBody::InputHands(_) => RecordKind::InputHands,
            LogBody::InputPeripheral(_) => RecordKind::InputPeripheral,
            LogBody::Command(_) => RecordKind::Command,
            LogBody::SimConfig(_) => RecordKind::SimConfig,
            LogBody::GestureEvent(_) => RecordKind::GestureEvent,
            LogBody::Supervisor(_) => RecordKind::Supervisor,
            LogBody::StateHash(_) => RecordKind::StateHash,
            LogBody::Metric(_) => RecordKind::Metric,
            LogBody::Annotation(_) => RecordKind::Annotation,
            LogBody::Measurement(_) => RecordKind::Measurement,
            LogBody::OperatorChange(_) => RecordKind::OperatorChange,
            LogBody::ToolArming(_) => RecordKind::ToolArming,
            LogBody::RiskEvent(_) => RecordKind::RiskEvent,
            LogBody::RiskAck(_) => RecordKind::RiskAck,
            LogBody::SessionEnd(_) => RecordKind::SessionEnd,
        }
    }
}

impl Validate for LogBody {
    fn validate(&self) -> Result<(), ContractError> {
        match self {
            LogBody::SessionStart(d) => d.validate(),
            LogBody::InputHands(d) => {
                check::u53("tick", d.tick)?;
                check::nested("frame", &d.frame)
            }
            LogBody::InputPeripheral(d) => {
                check::u53("tick", d.tick)?;
                check::nested("inputs", &d.inputs)
            }
            LogBody::Command(d) => {
                check::u53("tick", d.tick)?;
                check::nested("command", &d.command)?;
                check::ensure(
                    (d.status == CommandStatus::Rejected) == d.reason.is_some(),
                    "reason",
                    "present exactly when the command was rejected",
                )
            }
            LogBody::SimConfig(d) => {
                check::u53("tick", d.tick)?;
                check::int_range("substeps", d.substeps.into(), 1, 1024)
            }
            LogBody::GestureEvent(d) => check::nested("event", &d.event),
            LogBody::Supervisor(d) => d.validate(),
            LogBody::StateHash(d) => check::u53("tick", d.tick),
            LogBody::Metric(d) => d.validate(),
            LogBody::Annotation(d) => {
                check::u53("tick", d.tick)?;
                check::nested("annotation", &d.annotation)
            }
            LogBody::Measurement(d) => {
                check::u53("tick", d.tick)?;
                check::nested("measurement", &d.measurement)
            }
            LogBody::OperatorChange(d) => check::u53("tick", d.tick),
            LogBody::ToolArming(d) => d.validate(),
            LogBody::RiskEvent(d) => check::nested("risk", &d.risk),
            LogBody::RiskAck(d) => {
                check::u53("tick", d.tick)?;
                check::int_range("risk_id", d.risk_id, 1, MAX_SAFE_INTEGER)
            }
            LogBody::SessionEnd(d) => {
                check::u53("tick", d.tick)?;
                check::int_range("record_count", d.record_count, 2, MAX_SAFE_INTEGER)
            }
        }
    }
}

/// One record of a session log (`session-log-record.schema.json`).
#[derive(Debug, Clone, PartialEq)]
pub struct LogRecord {
    /// Index of the record: 0 for the first, no gaps.
    pub seq: u64,
    /// Runtime monotonic clock when the record was produced, nanoseconds; never decreases.
    pub t_ns: u64,
    /// Kind and content.
    pub body: LogBody,
    /// Hash of the previous line (64 zeros for record 0).
    pub prev: Sha256Hex,
}

impl Validate for LogRecord {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("seq", self.seq)?;
        check::u53("t_ns", self.t_ns)?;
        check::nested("data", &self.body)
    }
}

impl Serialize for LogRecord {
    /// Members in the order the specification recommends to writers:
    /// `seq`, `t_ns`, `kind`, `data`, `prev`.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut record = serializer.serialize_struct("LogRecord", 5)?;
        record.serialize_field("seq", &self.seq)?;
        record.serialize_field("t_ns", &self.t_ns)?;
        record.serialize_field("kind", &self.body.kind())?;
        match &self.body {
            LogBody::SessionStart(d) => record.serialize_field("data", d)?,
            LogBody::InputHands(d) => record.serialize_field("data", d)?,
            LogBody::InputPeripheral(d) => record.serialize_field("data", d)?,
            LogBody::Command(d) => record.serialize_field("data", d)?,
            LogBody::SimConfig(d) => record.serialize_field("data", d)?,
            LogBody::GestureEvent(d) => record.serialize_field("data", d)?,
            LogBody::Supervisor(d) => record.serialize_field("data", d)?,
            LogBody::StateHash(d) => record.serialize_field("data", d)?,
            LogBody::Metric(d) => record.serialize_field("data", d)?,
            LogBody::Annotation(d) => record.serialize_field("data", d)?,
            LogBody::Measurement(d) => record.serialize_field("data", d)?,
            LogBody::OperatorChange(d) => record.serialize_field("data", d)?,
            LogBody::ToolArming(d) => record.serialize_field("data", d)?,
            LogBody::RiskEvent(d) => record.serialize_field("data", d)?,
            LogBody::RiskAck(d) => record.serialize_field("data", d)?,
            LogBody::SessionEnd(d) => record.serialize_field("data", d)?,
        }
        record.serialize_field("prev", &self.prev)?;
        record.end()
    }
}

macro_rules! record_wire {
    ($( $variant:ident($data:ty) ),+ $(,)?) => {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
        enum RecordWire {
            $( $variant { seq: u64, t_ns: u64, data: $data, prev: Sha256Hex } ),+
        }

        impl<'de> Deserialize<'de> for LogRecord {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Ok(match RecordWire::deserialize(deserializer)? {
                    $( RecordWire::$variant { seq, t_ns, data, prev } => LogRecord {
                        seq,
                        t_ns,
                        body: LogBody::$variant(data),
                        prev,
                    } ),+
                })
            }
        }
    };
}

record_wire!(
    SessionStart(Box<SessionStart>),
    InputHands(InputHands),
    InputPeripheral(InputPeripheral),
    Command(CommandRecord),
    SimConfig(SimConfig),
    GestureEvent(GestureRecord),
    Supervisor(SupervisorTransition),
    StateHash(StateHash),
    Metric(Metric),
    Annotation(AnnotationRecord),
    Measurement(MeasurementRecord),
    OperatorChange(OperatorChange),
    ToolArming(ToolArming),
    RiskEvent(RiskRecord),
    RiskAck(RiskAck),
    SessionEnd(SessionEnd),
);

/// Why a line cannot be read as a record of log format 1.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RecordError {
    /// The line is not strict JSON.
    #[error("not strict JSON: {0}")]
    Json(String),
    /// The JSON does not have the shape of a record.
    #[error("not a session-log record: {0}")]
    Shape(String),
    /// The record breaks a rule of its contract.
    #[error(transparent)]
    Contract(#[from] ContractError),
}

/// Reads one line (without its line feed) as a record: strict JSON, record shape and contract
/// rules. This is the typed, second layer of the specification; it says nothing about the
/// chain.
///
/// `seq` and `t_ns` must be integer literals (`12`, not `12.0` nor `1.2e1`), as section 1 of
/// the specification requires of every record; the other integers are read by value, as the
/// schema reads them.
pub fn parse_record(line: &[u8]) -> Result<LogRecord, RecordError> {
    let document = strict_json::parse(line).map_err(|e| RecordError::Json(e.to_string()))?;
    for name in ["seq", "t_ns"] {
        let number = document
            .get(name)
            .and_then(strict_json::Value::as_number);
        if number.is_some_and(|number| !number.is_integer_literal()) {
            return Err(RecordError::Shape(format!(
                "`{name}` is not an integer literal"
            )));
        }
    }
    let record: LogRecord =
        strict_json::from_value(&document).map_err(|e| RecordError::Shape(e.to_string()))?;
    record.validate()?;
    Ok(record)
}

/// SHA-256 of the simulation state as `state_hash` records define it (section 4 of the
/// specification): particle positions as little-endian f32 triples followed by the bitmap of
/// removed tetrahedra (`ceil(n / 8)` bytes, tetrahedron `i` in bit `i mod 8` of byte
/// `i div 8`, least significant bit first, 1 = removed, spare bits 0).
///
/// The hash is over bit patterns: `-0.0` and `0.0` give different hashes.
#[must_use]
pub fn state_sha256(positions: &[[f32; 3]], removed_tets: &[bool]) -> Sha256Hex {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for position in positions {
        for component in position {
            hasher.update(component.to_le_bytes());
        }
    }
    for chunk in removed_tets.chunks(8) {
        let mut byte = 0u8;
        for (bit, removed) in chunk.iter().enumerate() {
            if *removed {
                byte |= 1 << bit;
            }
        }
        hasher.update([byte]);
    }
    Sha256Hex::from_bytes(hasher.finalize().into())
}

// ---------------------------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------------------------

/// Why [`ChainWriter`] refuses a record. The writer state does not change on error.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ChainWriteError {
    /// Record 0 must be `session_start`.
    #[error("the first record must be session_start, not {0}")]
    FirstMustBeSessionStart(RecordKind),
    /// `session_start` appears only as record 0.
    #[error("session_start can only be record 0")]
    SecondSessionStart,
    /// Nothing follows `session_end`.
    #[error("the log is closed: session_end was already written")]
    Closed,
    /// `t_ns` went back or does not fit in 53 bits.
    #[error("t_ns {t_ns} is lower than the previous {previous} or exceeds 2^53 - 1")]
    Time {
        /// Value offered.
        t_ns: u64,
        /// `t_ns` of the previous record.
        previous: u64,
    },
    /// `session_end.record_count` is not the `seq` of that record plus one.
    #[error("session_end.record_count is {found}, expected {expected}")]
    RecordCount {
        /// `seq` + 1.
        expected: u64,
        /// Value offered.
        found: u64,
    },
    /// The record breaks a rule of its contract.
    #[error(transparent)]
    Contract(#[from] ContractError),
    /// The serialised line exceeds [`MAX_LINE_BYTES`]. Defensive: the bounds of the record
    /// contracts keep every valid record far below the limit.
    #[error("line of {0} bytes exceeds the limit")]
    LineTooLong(usize),
    /// The record could not be serialised (for example a non-finite number).
    #[error("cannot serialise the record: {0}")]
    Serialize(String),
}

/// A line produced by [`ChainWriter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenRecord {
    /// `seq` of the record.
    pub seq: u64,
    /// The line, compact JSON, **without** the line feed.
    pub line: String,
    /// SHA-256 of the line bytes: `prev` of the next record.
    pub sha256: Sha256Hex,
}

impl WrittenRecord {
    /// The bytes to append to the file in one write: the line and one line feed.
    #[must_use]
    pub fn into_bytes_with_lf(self) -> Vec<u8> {
        let mut bytes = self.line.into_bytes();
        bytes.push(b'\n');
        bytes
    }
}

/// Builds the lines of one session log, keeping the chain and the structure rules a writer is
/// responsible for: record 0 is the only `session_start`, `t_ns` never decreases, nothing
/// follows `session_end`, `session_end.record_count` is its `seq` + 1, every record follows its
/// contract and fits in a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainWriter {
    next_seq: u64,
    prev: Sha256Hex,
    last_t_ns: u64,
    closed: bool,
}

impl Default for ChainWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl ChainWriter {
    /// A writer for a new log.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            next_seq: 0,
            prev: GENESIS_PREV,
            last_t_ns: 0,
            closed: false,
        }
    }

    /// Number of records written so far (also the `seq` of the next one).
    #[must_use]
    pub const fn records(&self) -> u64 {
        self.next_seq
    }

    /// Hash of the last line written; `None` before the first record.
    #[must_use]
    pub fn last_record_sha256(&self) -> Option<Sha256Hex> {
        (self.next_seq > 0).then_some(self.prev)
    }

    /// Whether `session_end` was written.
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    /// Produces the next line of the log.
    pub fn append(&mut self, t_ns: u64, body: LogBody) -> Result<WrittenRecord, ChainWriteError> {
        if self.closed {
            return Err(ChainWriteError::Closed);
        }
        let kind = body.kind();
        match (self.next_seq, kind) {
            (0, RecordKind::SessionStart) => {}
            (0, other) => return Err(ChainWriteError::FirstMustBeSessionStart(other)),
            (_, RecordKind::SessionStart) => return Err(ChainWriteError::SecondSessionStart),
            _ => {}
        }
        if t_ns < self.last_t_ns || t_ns > MAX_SAFE_INTEGER {
            return Err(ChainWriteError::Time {
                t_ns,
                previous: self.last_t_ns,
            });
        }
        if let LogBody::SessionEnd(end) = &body {
            let expected = self.next_seq + 1;
            if end.record_count != expected {
                return Err(ChainWriteError::RecordCount {
                    expected,
                    found: end.record_count,
                });
            }
        }
        let record = LogRecord {
            seq: self.next_seq,
            t_ns,
            body,
            prev: self.prev,
        };
        record.validate()?;
        let line = serde_json::to_string(&record)
            .map_err(|e| ChainWriteError::Serialize(e.to_string()))?;
        if line.len() > MAX_LINE_BYTES {
            return Err(ChainWriteError::LineTooLong(line.len()));
        }
        let sha256 = Sha256Hex::of(line.as_bytes());
        let written = WrittenRecord {
            seq: record.seq,
            line,
            sha256,
        };
        self.next_seq += 1;
        self.prev = sha256;
        self.last_t_ns = t_ns;
        self.closed = kind == RecordKind::SessionEnd;
        Ok(written)
    }

    /// Writes `session_end`, filling `record_count` with the right value.
    pub fn append_session_end(
        &mut self,
        t_ns: u64,
        tick: u64,
        reason: SessionEndReason,
        ended_at: Timestamp,
        final_state_sha256: Option<Sha256Hex>,
    ) -> Result<WrittenRecord, ChainWriteError> {
        let record_count = self.next_seq + 1;
        self.append(
            t_ns,
            LogBody::SessionEnd(SessionEnd {
                tick,
                reason,
                ended_at,
                record_count,
                final_state_sha256,
            }),
        )
    }
}

// ---------------------------------------------------------------------------------------------
// Verifier
// ---------------------------------------------------------------------------------------------

str_enum! {
    /// Verdict of the chain verification.
    pub enum Verdict {
        Complete => "complete",
        Incomplete => "incomplete",
        Broken => "broken",
        Invalid => "invalid",
    }
}

str_enum! {
    /// Why a file is `invalid`.
    pub enum InvalidReason {
        EmptyFile => "empty_file",
        NoCompleteRecord => "no_complete_record",
        RecordAfterSessionEnd => "record_after_session_end",
        LineTooLong => "line_too_long",
        NotJson => "not_json",
        Seq => "seq",
        TNs => "t_ns",
        FirstNotSessionStart => "first_not_session_start",
    }
}

/// Result of verifying a session log, with the fields of section 7.2 of the specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VerifyReport {
    /// `complete`, `incomplete`, `broken` or `invalid`.
    pub verdict: Verdict,
    /// Number of verified records: leading lines that passed every check.
    pub records: u64,
    /// Hash of the last verified record.
    pub last_record_sha256: Option<Sha256Hex>,
    /// Bytes after the last line feed (0 if the file ends with one): a truncated record.
    pub truncated_tail_bytes: u64,
    /// With `broken`: index of the line whose `prev` does not match.
    pub first_broken_seq: Option<u64>,
    /// With `invalid`: index of the line that failed (`None` for `empty_file` and
    /// `no_complete_record`).
    pub line: Option<u64>,
    /// With `invalid`: why.
    pub reason: Option<InvalidReason>,
    /// `seq` of the verified records that do not conform to the record contract. Never changes
    /// the verdict.
    pub schema_errors: Vec<u64>,
}

impl VerifyReport {
    /// Whether the file ends in a truncated record.
    #[must_use]
    pub const fn is_truncated(&self) -> bool {
        self.truncated_tail_bytes > 0
    }

    /// Whether the log may be replayed as far as the chain is concerned: verdict `complete` or
    /// `incomplete` and no schema errors (section 6 of the specification, step 1). The
    /// structure rules of section 3 are a separate precondition this report does not cover.
    #[must_use]
    pub fn is_replayable(&self) -> bool {
        matches!(self.verdict, Verdict::Complete | Verdict::Incomplete)
            && self.schema_errors.is_empty()
    }
}

/// Whether a verified line conforms to the record contract, judged with the DTOs of this crate
/// ([`parse_record`]). It is the default second layer of the verifiers.
///
/// It is not a JSON Schema validator: the differences are listed in the crate README. A
/// consumer that has one can plug it in with [`ChainVerifier::with_record_check`].
#[must_use]
pub fn record_conforms(_seq: u64, line: &[u8]) -> bool {
    parse_record(line).is_ok()
}

/// Incremental verifier: feed the file in chunks of any size with [`ChainVerifier::push`] and
/// call [`ChainVerifier::finish`]. Memory use is bounded by one line.
pub struct ChainVerifier<C = fn(u64, &[u8]) -> bool> {
    record_check: C,
    /// Bytes of the line being read, never more than `MAX_LINE_BYTES + 1`.
    current: Vec<u8>,
    /// True length of the line being read.
    current_len: u64,
    total_bytes: u64,
    lines: u64,
    expected_prev: String,
    last_t_ns: u64,
    ended: bool,
    outcome: Option<(Verdict, Option<InvalidReason>, u64)>,
    records: u64,
    last_record_sha256: Option<Sha256Hex>,
    schema_errors: Vec<u64>,
}

impl ChainVerifier {
    /// A verifier whose second layer is [`record_conforms`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_record_check(record_conforms)
    }
}

impl Default for ChainVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: FnMut(u64, &[u8]) -> bool> ChainVerifier<C> {
    /// A verifier with a custom second layer: `record_check(seq, line)` says whether a verified
    /// line conforms to `session-log-record.schema.json`.
    pub fn with_record_check(record_check: C) -> Self {
        Self {
            record_check,
            current: Vec::new(),
            current_len: 0,
            total_bytes: 0,
            lines: 0,
            expected_prev: GENESIS_PREV.to_hex(),
            last_t_ns: 0,
            ended: false,
            outcome: None,
            records: 0,
            last_record_sha256: None,
            schema_errors: Vec::new(),
        }
    }

    /// Whether the verdict is already decided (`broken` or `invalid`). Further bytes only
    /// affect `truncated_tail_bytes`.
    #[must_use]
    pub const fn is_decided(&self) -> bool {
        self.outcome.is_some()
    }

    /// Feeds the next bytes of the file.
    pub fn push(&mut self, mut bytes: &[u8]) {
        self.total_bytes += bytes.len() as u64;
        while let Some(lf) = bytes.iter().position(|b| *b == b'\n') {
            self.extend_current(&bytes[..lf]);
            self.end_line();
            bytes = &bytes[lf + 1..];
        }
        self.extend_current(bytes);
    }

    /// Feeds one complete line, without its line feed.
    pub fn push_line(&mut self, line: &[u8]) {
        self.total_bytes += line.len() as u64 + 1;
        self.extend_current(line);
        self.end_line();
    }

    fn extend_current(&mut self, part: &[u8]) {
        self.current_len += part.len() as u64;
        if self.outcome.is_none() {
            // Keep one byte beyond the limit at most: enough to know the line is too long.
            let room = (MAX_LINE_BYTES + 1).saturating_sub(self.current.len());
            self.current
                .extend_from_slice(&part[..part.len().min(room)]);
        }
    }

    fn end_line(&mut self) {
        let index = self.lines;
        self.lines += 1;
        if self.outcome.is_none() {
            let line = std::mem::take(&mut self.current);
            if let Err((verdict, reason)) = self.check_line(index, &line, self.current_len) {
                self.outcome = Some((verdict, reason, index));
            }
            // Reuse the allocation for the next line.
            self.current = line;
        }
        self.current.clear();
        self.current_len = 0;
    }

    /// The seven checks of section 7.1, in order, for line `n`.
    fn check_line(
        &mut self,
        n: u64,
        line: &[u8],
        true_len: u64,
    ) -> Result<(), (Verdict, Option<InvalidReason>)> {
        let invalid = |reason| Err((Verdict::Invalid, Some(reason)));
        if self.ended {
            return invalid(InvalidReason::RecordAfterSessionEnd);
        }
        if true_len > MAX_LINE_BYTES as u64 {
            return invalid(InvalidReason::LineTooLong);
        }
        let document = match strict_json::parse(line) {
            Ok(document) if document.is_object() => document,
            _ => return invalid(InvalidReason::NotJson),
        };
        let integer = |name: &str| {
            document
                .get(name)
                .and_then(strict_json::Value::as_number)
                .and_then(strict_json::Number::as_u64)
        };
        if integer("seq") != Some(n) {
            return invalid(InvalidReason::Seq);
        }
        let t_ns = match integer("t_ns") {
            Some(t) if t <= MAX_SAFE_INTEGER && t >= self.last_t_ns => t,
            _ => return invalid(InvalidReason::TNs),
        };
        let kind = document.get("kind").and_then(strict_json::Value::as_str);
        if n == 0 && kind != Some(RecordKind::SessionStart.as_str()) {
            return invalid(InvalidReason::FirstNotSessionStart);
        }
        let prev = document.get("prev").and_then(strict_json::Value::as_str);
        if prev != Some(self.expected_prev.as_str()) {
            return Err((Verdict::Broken, None));
        }
        let hash = Sha256Hex::of(line);
        self.expected_prev = hash.to_hex();
        self.last_t_ns = t_ns;
        self.records = n + 1;
        self.last_record_sha256 = Some(hash);
        self.ended = kind == Some(RecordKind::SessionEnd.as_str());
        if !(self.record_check)(n, line) {
            self.schema_errors.push(n);
        }
        Ok(())
    }

    /// Ends the verification: whatever follows the last line feed is the truncated tail.
    pub fn finish(self) -> VerifyReport {
        let tail = self.current_len;
        self.finish_with_tail(tail)
    }

    fn finish_with_tail(self, truncated_tail_bytes: u64) -> VerifyReport {
        let mut report = VerifyReport {
            verdict: Verdict::Incomplete,
            records: self.records,
            last_record_sha256: self.last_record_sha256,
            truncated_tail_bytes,
            first_broken_seq: None,
            line: None,
            reason: None,
            schema_errors: self.schema_errors,
        };
        if self.total_bytes == 0 && truncated_tail_bytes == 0 {
            report.verdict = Verdict::Invalid;
            report.reason = Some(InvalidReason::EmptyFile);
        } else if self.lines == 0 {
            report.verdict = Verdict::Invalid;
            report.reason = Some(InvalidReason::NoCompleteRecord);
        } else if let Some((verdict, reason, index)) = self.outcome {
            report.verdict = verdict;
            report.reason = reason;
            match verdict {
                Verdict::Broken => report.first_broken_seq = Some(index),
                _ => report.line = Some(index),
            }
        } else if self.ended && truncated_tail_bytes == 0 {
            report.verdict = Verdict::Complete;
        }
        report
    }
}

/// Verifies a log given as its complete lines (each without its line feed) and the number of
/// bytes that follow the last line feed.
///
/// No lines and no tail is an empty file; no lines and a tail is a file without a complete
/// record.
pub fn verify_chain<I>(lines: I, truncated_tail_bytes: u64) -> VerifyReport
where
    I: IntoIterator,
    I::Item: AsRef<[u8]>,
{
    verify_chain_with(lines, truncated_tail_bytes, record_conforms)
}

/// [`verify_chain`] with a custom second layer (see [`ChainVerifier::with_record_check`]).
pub fn verify_chain_with<I, C>(lines: I, truncated_tail_bytes: u64, record_check: C) -> VerifyReport
where
    I: IntoIterator,
    I::Item: AsRef<[u8]>,
    C: FnMut(u64, &[u8]) -> bool,
{
    let mut verifier = ChainVerifier::with_record_check(record_check);
    for line in lines {
        verifier.push_line(line.as_ref());
    }
    verifier.finish_with_tail(truncated_tail_bytes)
}

/// Verifies the bytes of a whole log file.
#[must_use]
pub fn verify_log_bytes(data: &[u8]) -> VerifyReport {
    let mut verifier = ChainVerifier::new();
    verifier.push(data);
    verifier.finish()
}

/// Splits file bytes as the specification does: the complete lines (without their line feed)
/// and the bytes after the last line feed.
#[must_use]
pub fn split_lines(data: &[u8]) -> (Vec<&[u8]>, &[u8]) {
    let mut lines: Vec<&[u8]> = data.split(|b| *b == b'\n').collect();
    // `split` always yields at least one item; the last one is what follows the last LF.
    let tail = lines.pop().unwrap_or(&[]);
    (lines, tail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::SessionRole;
    use crate::ids::CaseId;
    use rand::seq::SliceRandom;
    use rand::{Rng, SeedableRng};
    use rand_chacha::ChaCha8Rng;

    fn session_start() -> LogBody {
        LogBody::SessionStart(Box::new(SessionStart {
            log_format: ConstU32,
            session_id: SessionId::parse("6f1c2a54-9d0e-4c1b-8a3f-2b7e5d9c0a11").unwrap(),
            started_at: Timestamp::parse("2026-03-01T10:00:00Z").unwrap(),
            runtime: RuntimeInfo {
                name: "starkpel-edge".to_owned(),
                version: Semver::parse("0.1.0").unwrap(),
                target: TargetTriple::new("x86_64-unknown-linux-gnu").unwrap(),
            },
            device: None,
            tick_rate_hz: 120,
            start_tick: 0,
            sim: SimSettings {
                quality: Quality::Medium,
                substeps: 4,
            },
            mode: Mode::Function,
            tool: Tool::Navigate,
            case: CaseRef {
                case_id: CaseId::parse("0b9f6a3e-5c1d-4e2f-9a7b-3c4d5e6f7a8b").unwrap(),
                case_version: 1,
                manifest_sha256: Sha256Hex::of(b"manifest"),
            },
            case_signature_verified: true,
            case_identity_confirmed: ConstBool,
            hands_source: Slug::new("sim.script").unwrap(),
            peripheral_source: PeripheralSource::SimScript,
            operator: UserId::new("u-1").unwrap(),
            authorized_users: vec![SessionUser {
                user_id: UserId::new("u-1").unwrap(),
                role: SessionRole::Surgeon,
            }],
            ticket_id: None,
            scope_note: Some("Ensayo sintético: ñ, é, 手".to_owned()),
        }))
    }

    fn peripheral(tick: u64) -> LogBody {
        LogBody::InputPeripheral(InputPeripheral {
            tick,
            inputs: PeripheralInputs::INITIAL,
        })
    }

    fn sample(tick: u64, value: f64) -> LogBody {
        LogBody::Metric(Metric::Sample(MetricSample {
            tick,
            name: "pointing.error_norm".to_owned(),
            value,
            unit: MetricUnit::Mm,
            attrs: BTreeMap::from([("trial".to_owned(), serde_json::json!(3))]),
        }))
    }

    /// A complete log of `middle + 3` records and its file bytes.
    fn build_log(middle: u64) -> (Vec<WrittenRecord>, Vec<u8>) {
        let mut writer = ChainWriter::new();
        let mut records = vec![
            writer.append(1_000, session_start()).unwrap(),
            writer.append(1_000, peripheral(0)).unwrap(),
        ];
        for i in 0..middle {
            records.push(
                writer
                    .append(2_000 + i * 10, sample(i, i as f64 * 0.5))
                    .unwrap(),
            );
        }
        records.push(
            writer
                .append_session_end(
                    9_000_000,
                    middle,
                    SessionEndReason::Completed,
                    Timestamp::parse("2026-03-01T10:05:00Z").unwrap(),
                    None,
                )
                .unwrap(),
        );
        assert!(writer.is_closed());
        assert_eq!(writer.records(), middle + 3);
        assert_eq!(
            writer.last_record_sha256(),
            records.last().map(|r| r.sha256)
        );
        let bytes = records
            .iter()
            .cloned()
            .flat_map(WrittenRecord::into_bytes_with_lf)
            .collect();
        (records, bytes)
    }

    fn file_of(lines: &[&str]) -> Vec<u8> {
        lines
            .iter()
            .flat_map(|l| [l.as_bytes(), b"\n"].concat())
            .collect()
    }

    #[test]
    fn writer_output_verifies_as_complete() {
        let (records, bytes) = build_log(5);
        let report = verify_log_bytes(&bytes);
        assert_eq!(
            report,
            VerifyReport {
                verdict: Verdict::Complete,
                records: 8,
                last_record_sha256: Some(records[7].sha256),
                truncated_tail_bytes: 0,
                first_broken_seq: None,
                line: None,
                reason: None,
                schema_errors: vec![],
            }
        );
        assert!(report.is_replayable() && !report.is_truncated());
        // Writer conventions: compact, members in the recommended order, non-ASCII kept as
        // UTF-8, chained by the hash of the exact bytes.
        assert!(records[0]
            .line
            .starts_with(r#"{"seq":0,"t_ns":1000,"kind":"session_start","data":{"log_format":1,"#));
        assert!(records[0]
            .line
            .ends_with(&format!(r#","prev":"{}"}}"#, "0".repeat(64))));
        assert!(records[0].line.contains("ñ, é, 手"));
        for pair in records.windows(2) {
            assert_eq!(pair[0].sha256, Sha256Hex::of(pair[0].line.as_bytes()));
            assert!(pair[1]
                .line
                .ends_with(&format!(r#","prev":"{}"}}"#, pair[0].sha256)));
        }
        // Every line reads back as the record that was written.
        for record in &records {
            let parsed = parse_record(record.line.as_bytes()).unwrap();
            assert_eq!(parsed.seq, record.seq);
            assert_eq!(serde_json::to_string(&parsed).unwrap(), record.line);
        }
    }

    #[test]
    fn the_three_entry_points_agree() {
        let (_, bytes) = build_log(4);
        let whole = verify_log_bytes(&bytes);
        let (lines, tail) = split_lines(&bytes);
        assert_eq!(tail.len(), 0);
        assert_eq!(verify_chain(lines.iter(), 0), whole);
        // Any chunking of the stream gives the same report.
        let mut rng = ChaCha8Rng::seed_from_u64(5);
        for _ in 0..50 {
            let cut = rng.gen_range(0..=bytes.len());
            let truncated = &bytes[..cut];
            let expected = verify_log_bytes(truncated);
            let mut verifier = ChainVerifier::new();
            let mut rest = truncated;
            while !rest.is_empty() {
                let step = rng.gen_range(1..=rest.len().min(97));
                verifier.push(&rest[..step]);
                rest = &rest[step..];
            }
            assert_eq!(verifier.finish(), expected);
            let (lines, tail) = split_lines(truncated);
            assert_eq!(verify_chain(lines, tail.len() as u64), expected);
        }
    }

    #[test]
    fn altered_line_breaks_the_chain_at_the_next_record() {
        let (records, bytes) = build_log(5);
        let text = String::from_utf8(bytes).unwrap();
        // Edit the value of record 3 without recomputing anything.
        let altered = text.replacen(r#""value":0.5"#, r#""value":0.6"#, 1);
        assert_ne!(altered, text);
        let report = verify_log_bytes(altered.as_bytes());
        assert_eq!(report.verdict, Verdict::Broken);
        assert_eq!(report.first_broken_seq, Some(4));
        assert_eq!(report.records, 4);
        // The altered record itself still "verifies": its own `prev` is intact.
        assert_ne!(report.last_record_sha256, Some(records[3].sha256));
        assert_eq!((report.line, report.reason), (None, None));
        assert!(!report.is_replayable());

        // Altering the last record is not detectable from inside the file: the external anchor
        // is last_record_sha256.
        let altered_last = text.replacen(r#""reason":"completed""#, r#""reason":"shutdown""#, 1);
        let report = verify_log_bytes(altered_last.as_bytes());
        assert_eq!(report.verdict, Verdict::Complete);
        assert_ne!(report.last_record_sha256, Some(records[7].sha256));
    }

    #[test]
    fn deleted_line_is_detected() {
        let (records, _) = build_log(5);
        let lines: Vec<&str> = records.iter().map(|r| r.line.as_str()).collect();
        // Deleting a middle line: the next one has the wrong seq.
        let mut without_3 = lines.clone();
        without_3.remove(3);
        let report = verify_log_bytes(&file_of(&without_3));
        assert_eq!(
            (report.verdict, report.reason, report.line, report.records),
            (Verdict::Invalid, Some(InvalidReason::Seq), Some(3), 3)
        );
        // Deleting the first line: the file no longer starts at seq 0.
        let report = verify_log_bytes(&file_of(&lines[1..]));
        assert_eq!(
            (report.verdict, report.reason, report.line, report.records),
            (Verdict::Invalid, Some(InvalidReason::Seq), Some(0), 0)
        );
        assert_eq!(report.last_record_sha256, None);
        // Deleting the last line: integral but incomplete.
        let report = verify_log_bytes(&file_of(&lines[..lines.len() - 1]));
        assert_eq!((report.verdict, report.records), (Verdict::Incomplete, 7));
        assert_eq!(report.last_record_sha256, Some(records[6].sha256));
    }

    #[test]
    fn reordered_lines_are_detected() {
        let (records, _) = build_log(5);
        let lines: Vec<&str> = records.iter().map(|r| r.line.as_str()).collect();
        let mut swapped = lines.clone();
        swapped.swap(3, 4);
        let report = verify_log_bytes(&file_of(&swapped));
        assert_eq!(
            (report.verdict, report.reason, report.line, report.records),
            (Verdict::Invalid, Some(InvalidReason::Seq), Some(3), 3)
        );
        // Any permutation other than the identity fails, and never at a later line than the
        // first displaced one.
        let mut rng = ChaCha8Rng::seed_from_u64(99);
        for _ in 0..40 {
            let mut shuffled = lines.clone();
            shuffled.shuffle(&mut rng);
            let first_moved = shuffled.iter().zip(&lines).position(|(a, b)| a != b);
            let report = verify_log_bytes(&file_of(&shuffled));
            match first_moved {
                None => assert_eq!(report.verdict, Verdict::Complete),
                Some(index) => {
                    assert_eq!(report.verdict, Verdict::Invalid);
                    assert_eq!(report.line, Some(index as u64));
                    assert_eq!(report.records, index as u64);
                }
            }
        }
    }

    #[test]
    fn truncated_file_is_incomplete_up_to_the_last_whole_record() {
        let (records, bytes) = build_log(5);
        // Cut in the middle of record 5.
        let start_of_5: usize = records[..5].iter().map(|r| r.line.len() + 1).sum();
        let cut = start_of_5 + records[5].line.len() / 2;
        let report = verify_log_bytes(&bytes[..cut]);
        assert_eq!(report.verdict, Verdict::Incomplete);
        assert_eq!(report.records, 5);
        assert_eq!(report.last_record_sha256, Some(records[4].sha256));
        assert_eq!(
            report.truncated_tail_bytes,
            (records[5].line.len() / 2) as u64
        );
        assert!(report.is_truncated() && report.is_replayable());
        // A whole last line without its line feed is still a truncated tail.
        let report = verify_log_bytes(&bytes[..bytes.len() - 1]);
        assert_eq!(report.verdict, Verdict::Incomplete);
        assert_eq!(report.records, 7);
        assert_eq!(report.truncated_tail_bytes, records[7].line.len() as u64);
        // A tail after session_end also makes the file incomplete.
        let mut with_tail = bytes.clone();
        with_tail.extend_from_slice(b"{\"seq\":8");
        let report = verify_log_bytes(&with_tail);
        assert_eq!(
            (report.verdict, report.records, report.truncated_tail_bytes),
            (Verdict::Incomplete, 8, 8)
        );
        // Only part of the first line.
        let report = verify_log_bytes(&bytes[..10]);
        assert_eq!(
            (
                report.verdict,
                report.reason,
                report.line,
                report.truncated_tail_bytes
            ),
            (
                Verdict::Invalid,
                Some(InvalidReason::NoCompleteRecord),
                None,
                10
            )
        );
        let report = verify_log_bytes(b"");
        assert_eq!(
            (report.verdict, report.reason, report.line),
            (Verdict::Invalid, Some(InvalidReason::EmptyFile), None)
        );
        assert_eq!(
            verify_chain(Vec::<&[u8]>::new(), 0).reason,
            Some(InvalidReason::EmptyFile)
        );
        assert_eq!(
            verify_chain(Vec::<&[u8]>::new(), 7).reason,
            Some(InvalidReason::NoCompleteRecord)
        );
    }

    #[test]
    fn per_line_checks_stop_at_the_first_failure() {
        let (records, bytes) = build_log(2);
        let lines: Vec<&str> = records.iter().map(|r| r.line.as_str()).collect();
        let verdict = |data: &[u8]| {
            let r = verify_log_bytes(data);
            (r.verdict, r.reason, r.line, r.first_broken_seq)
        };
        // A record after session_end.
        let mut extra = bytes.clone();
        extra.extend_from_slice(b"{}\n");
        assert_eq!(
            verdict(&extra),
            (
                Verdict::Invalid,
                Some(InvalidReason::RecordAfterSessionEnd),
                Some(5),
                None
            )
        );
        // Not JSON, duplicate key, BOM, not an object.
        for bad in ["{", r#"{"seq":2,"seq":2}"#, "\u{feff}{}", "[]", ""] {
            let mut with_bad = lines[..2].to_vec();
            with_bad.push(bad);
            assert_eq!(
                verdict(&file_of(&with_bad)),
                (
                    Verdict::Invalid,
                    Some(InvalidReason::NotJson),
                    Some(2),
                    None
                ),
                "{bad:?}"
            );
        }
        // seq must be an integer literal equal to the line index.
        for bad_seq in ["2.0", "\"2\"", "3", "2e0", "null"] {
            let line = lines[2].replacen(r#"{"seq":2,"#, &format!(r#"{{"seq":{bad_seq},"#), 1);
            let mut with_bad = lines[..2].to_vec();
            with_bad.push(&line);
            assert_eq!(
                verdict(&file_of(&with_bad)),
                (Verdict::Invalid, Some(InvalidReason::Seq), Some(2), None),
                "{bad_seq}"
            );
        }
        // t_ns must be an integer literal, in range and not lower than the previous one.
        for bad_t in ["999", "2000.0", "9007199254740992", "\"2000\""] {
            let line = lines[2].replacen(r#""t_ns":2000,"#, &format!(r#""t_ns":{bad_t},"#), 1);
            assert_ne!(line, lines[2]);
            let mut with_bad = lines[..2].to_vec();
            with_bad.push(&line);
            assert_eq!(
                verdict(&file_of(&with_bad)),
                (Verdict::Invalid, Some(InvalidReason::TNs), Some(2), None),
                "{bad_t}"
            );
        }
        // The first record must be session_start (checked before its prev).
        let not_start = r#"{"seq":0,"t_ns":0,"kind":"metric","data":{},"prev":"x"}"#;
        assert_eq!(
            verdict(&file_of(&[not_start])),
            (
                Verdict::Invalid,
                Some(InvalidReason::FirstNotSessionStart),
                Some(0),
                None
            )
        );
        // prev in upper case, missing or of another type does not match.
        let upper = lines[2].replacen(
            &records[1].sha256.to_hex(),
            &records[1].sha256.to_hex().to_uppercase(),
            1,
        );
        let mut with_upper = lines[..2].to_vec();
        with_upper.push(&upper);
        // Only meaningful if the hash has a letter; SHA-256 output practically always does.
        assert_ne!(upper, lines[2]);
        assert_eq!(
            verdict(&file_of(&with_upper)),
            (Verdict::Broken, None, None, Some(2))
        );
        let no_prev = r#"{"seq":0,"t_ns":0,"kind":"session_start","data":{}}"#;
        assert_eq!(
            verdict(&file_of(&[no_prev])),
            (Verdict::Broken, None, None, Some(0))
        );
        // CR LF line endings: the CR belongs to line 0 and to its hash.
        let crlf: Vec<u8> = lines
            .iter()
            .flat_map(|l| [l.as_bytes(), b"\r\n"].concat())
            .collect();
        assert_eq!(verdict(&crlf), (Verdict::Broken, None, None, Some(1)));
    }

    #[test]
    fn too_long_line_is_invalid_without_buffering_it() {
        let (records, _) = build_log(0);
        let mut verifier = ChainVerifier::new();
        verifier.push_line(records[0].line.as_bytes());
        verifier.push_line(records[1].line.as_bytes());
        // A line of 3 MiB fed in pieces.
        let piece = vec![b'x'; 64 * 1024];
        for _ in 0..48 {
            verifier.push(&piece);
            assert!(verifier.current.len() <= MAX_LINE_BYTES + 1);
        }
        assert!(!verifier.is_decided(), "the line is not complete yet");
        verifier.push(b"\n{\"seq\":3");
        assert!(verifier.is_decided());
        let report = verifier.finish();
        assert_eq!(
            (report.verdict, report.reason, report.line, report.records),
            (
                Verdict::Invalid,
                Some(InvalidReason::LineTooLong),
                Some(2),
                2
            )
        );
        assert_eq!(report.truncated_tail_bytes, 8);

        // Exactly at the limit is not too long (it is simply not JSON here).
        let mut verifier = ChainVerifier::new();
        verifier.push_line(&vec![b'x'; MAX_LINE_BYTES]);
        assert_eq!(verifier.finish().reason, Some(InvalidReason::NotJson));
        let mut verifier = ChainVerifier::new();
        verifier.push_line(&vec![b'x'; MAX_LINE_BYTES + 1]);
        assert_eq!(verifier.finish().reason, Some(InvalidReason::LineTooLong));
    }

    #[test]
    fn schema_errors_never_change_the_verdict() {
        // A valid chain whose records are not records of log format 1.
        let line0 = r#"{"seq":0,"t_ns":0,"kind":"session_start","data":{"log_format":2},"prev":"0000000000000000000000000000000000000000000000000000000000000000"}"#;
        let line1 = format!(
            r#"{{"seq":1,"t_ns":5,"kind":"hologram","data":{{}},"prev":"{}"}}"#,
            Sha256Hex::of(line0.as_bytes())
        );
        let report = verify_log_bytes(&file_of(&[line0, &line1]));
        assert_eq!(report.verdict, Verdict::Incomplete);
        assert_eq!(report.records, 2);
        assert_eq!(report.schema_errors, vec![0, 1]);
        assert!(!report.is_replayable());
        // The second layer can be replaced.
        let (lines, tail) = split_lines(line0.as_bytes());
        assert!(lines.is_empty() && tail.len() == line0.len());
        let mut seen = Vec::new();
        let report = verify_chain_with([line0.as_bytes(), line1.as_bytes()], 0, |seq, line| {
            seen.push((seq, line.len()));
            true
        });
        assert!(report.schema_errors.is_empty());
        assert_eq!(seen, vec![(0, line0.len()), (1, line1.len())]);
    }

    #[test]
    fn writer_enforces_its_structure_rules() {
        let mut writer = ChainWriter::new();
        assert_eq!(writer.last_record_sha256(), None);
        assert_eq!(
            writer.append(0, peripheral(0)),
            Err(ChainWriteError::FirstMustBeSessionStart(
                RecordKind::InputPeripheral
            ))
        );
        assert_eq!(writer.records(), 0);
        writer.append(100, session_start()).unwrap();
        assert_eq!(
            writer.append(100, session_start()),
            Err(ChainWriteError::SecondSessionStart)
        );
        assert_eq!(
            writer.append(99, peripheral(0)),
            Err(ChainWriteError::Time {
                t_ns: 99,
                previous: 100
            })
        );
        assert!(matches!(
            writer.append(1 << 53, peripheral(0)),
            Err(ChainWriteError::Time { .. })
        ));
        // Contract violations are refused before they reach the file.
        let lost_but_pressed = LogBody::InputPeripheral(InputPeripheral {
            tick: 0,
            inputs: PeripheralInputs {
                connected: false,
                clutch_pressed: true,
                stop_asserted: true,
                aux_pressed: false,
            },
        });
        assert!(matches!(
            writer.append(100, lost_but_pressed),
            Err(ChainWriteError::Contract(_))
        ));
        assert!(matches!(
            writer.append(100, sample(0, f64::NAN)),
            Err(ChainWriteError::Contract(_))
        ));
        // The largest metric the contract allows (32 attributes of 200 characters that need a
        // six-byte escape each) stays far below the line limit.
        let largest = LogBody::Metric(Metric::Sample(MetricSample {
            tick: 0,
            name: "big".to_owned(),
            value: 0.0,
            unit: MetricUnit::Count,
            attrs: (0..32)
                .map(|i| (format!("a{i}"), serde_json::json!("\u{1}".repeat(200))))
                .collect(),
        }));
        let written = writer.append(100, largest).unwrap();
        assert!(written.line.len() > 32 * 200 * 6 && written.line.len() < MAX_LINE_BYTES / 10);
        let wrong_count = LogBody::SessionEnd(SessionEnd {
            tick: 0,
            reason: SessionEndReason::Completed,
            ended_at: Timestamp::parse("2026-03-01T10:05:00Z").unwrap(),
            record_count: 7,
            final_state_sha256: None,
        });
        assert_eq!(
            writer.append(200, wrong_count),
            Err(ChainWriteError::RecordCount {
                expected: 3,
                found: 7
            })
        );
        // Failed appends left the state untouched: the next seq is still 2.
        assert_eq!(writer.records(), 2);
        let end = writer
            .append_session_end(
                200,
                0,
                SessionEndReason::Shutdown,
                Timestamp::parse("2026-03-01T10:05:00Z").unwrap(),
                Some(Sha256Hex::of(b"state")),
            )
            .unwrap();
        assert_eq!(end.seq, 2);
        assert!(end.line.contains(r#""record_count":3"#));
        assert_eq!(
            writer.append(300, peripheral(1)),
            Err(ChainWriteError::Closed)
        );
    }

    #[test]
    fn record_kinds_and_metric_names() {
        assert_eq!(RecordKind::ALL.len(), 16);
        let inputs: Vec<_> = RecordKind::ALL.iter().filter(|k| k.is_input()).collect();
        assert_eq!(inputs.len(), 5);
        assert_eq!(session_start().kind(), RecordKind::SessionStart);
        for (name, ok) in [
            ("pointing.error_norm", true),
            ("a", true),
            ("a.b.c.d.e.f", true),
            ("a.b.c.d.e.f.g", false),
            ("Pointing", false),
            ("a..b", false),
            (".a", false),
            ("a.", false),
            ("a.1b", false),
            ("", false),
        ] {
            assert_eq!(is_metric_name(name), ok, "{name:?}");
        }
        assert!(!is_metric_name(&"a".repeat(97)));
        assert!(is_metric_name(&"a".repeat(96)));
        // Reserved names are plan forms, never samples.
        let reserved = MetricSample {
            tick: 0,
            name: "plan_final".to_owned(),
            value: 1.0,
            unit: MetricUnit::Count,
            attrs: BTreeMap::new(),
        };
        assert_eq!(reserved.validate().unwrap_err().path, "name");
        let nested_attr = MetricSample {
            name: "ok".to_owned(),
            attrs: BTreeMap::from([("k".to_owned(), serde_json::json!([1]))]),
            ..reserved.clone()
        };
        assert_eq!(nested_attr.validate().unwrap_err().path, "attrs.k");
        let bad_key = MetricSample {
            name: "ok".to_owned(),
            attrs: BTreeMap::from([("Bad Key".to_owned(), serde_json::json!(1))]),
            ..reserved
        };
        assert!(bad_key.validate().is_err());
        assert_eq!(
            PlanMetricName::for_stage(PlanStage::Final).stage(),
            PlanStage::Final
        );
    }

    #[test]
    fn metric_forms_are_told_apart_by_name() {
        let plan = r#"{"tick":4,"name":"plan_baseline","operator":"u-1","plan":{"skipped":true,"approach":null,"depth_mm":null,"length_mm":null,"width_mm":null,"changed":null}}"#;
        let parsed: Metric = serde_json::from_str(plan).unwrap();
        assert!(matches!(parsed, Metric::Plan(_)));
        assert!(parsed.validate().is_ok());
        assert_eq!(serde_json::to_string(&parsed).unwrap(), plan);
        let sample = r#"{"tick":4,"name":"cut.depth","value":2.5,"unit":"mm","attrs":{}}"#;
        let parsed: Metric = serde_json::from_str(sample).unwrap();
        assert!(matches!(parsed, Metric::Sample(_)));
        assert_eq!(serde_json::to_string(&parsed).unwrap(), sample);
        // A sample that uses a reserved name parses as a sample and fails validation.
        let reserved = r#"{"tick":4,"name":"plan_final","value":2.5,"unit":"mm","attrs":{}}"#;
        let parsed: Metric = serde_json::from_str(reserved).unwrap();
        assert!(parsed.validate().is_err());
        // Neither form.
        assert!(serde_json::from_str::<Metric>(r#"{"tick":4,"name":"x"}"#).is_err());
    }

    #[test]
    fn state_hash_follows_the_bit_layout() {
        // No particles, no tetrahedra: the hash of the empty string.
        assert_eq!(
            state_sha256(&[], &[]).to_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        // One particle and nine tetrahedra with the first and the last removed: 12 bytes of
        // positions, then bitmap bytes 0b0000_0001 and 0b0000_0001.
        let positions = [[1.0f32, -2.0, 0.5]];
        let mut removed = [false; 9];
        removed[0] = true;
        removed[8] = true;
        let mut expected = Vec::new();
        for c in positions[0] {
            expected.extend_from_slice(&c.to_le_bytes());
        }
        expected.extend_from_slice(&[0x01, 0x01]);
        assert_eq!(state_sha256(&positions, &removed), Sha256Hex::of(&expected));
        // Bit patterns, not values.
        assert_ne!(
            state_sha256(&[[0.0; 3]], &[]),
            state_sha256(&[[-0.0, 0.0, 0.0]], &[])
        );
    }
}
