//! Local WebSocket protocol between the edge runtime and its clients
//! (`ws-server-message.schema.json`, `ws-client-message.schema.json`, `specs/ws-protocol.md`).
//!
//! Text frames carry one JSON object with the envelope `{type, seq, t_ns, data}`. Here a
//! message is the envelope counters plus a body enum, so `type` and `data` cannot disagree.
//! Binary frames are in [`binary`].

pub mod binary;

use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::command::{CommandName, RuntimeCommand, SnapshotSlot};
use crate::common::{
    check_case_version, check_phase, check_reasons, Annotation, CommandOrigin, CommandRejectReason,
    CommandStatus, LatencyStageSummary, LatencyTargets, Measurement, Mode, Plane, Quality,
    RaisedCleared, RiskEvent, SessionEndReason, SessionState, SessionUser, SupervisorReason,
    SupervisorState, SupervisorTransition, Tool, ToolArming, Transform, Warning,
};
use crate::crypto::Sha256Hex;
use crate::error::{check, ContractError, Validate};
use crate::gesture_event::{GestureEvent, GesturePhase};
use crate::hand::{validate_hands, Hand, HandFrame};
use crate::ids::{CanonicalUuid, CaseId, Semver, SessionId, TicketId, UserId};
use crate::peripheral::PeripheralInputs;
use crate::serde_util::{nullable, optional, optional_nullable, ConstU32, Empty};
use crate::strict_json;

/// Protocol version implemented by this crate.
pub const PROTOCOL_VERSION: u16 = 1;

/// Largest text message a client may send, in bytes.
pub const MAX_CLIENT_TEXT_MESSAGE_BYTES: usize = 262_144;

const_string! {
    /// The `protocol` member of both hello messages.
    pub struct ProtocolName = "starkpel-ws";
}

str_enum! {
    /// Role of a connection (not the identity of the human operator).
    pub enum ConnectionRole {
        Controller => "controller",
        Observer => "observer",
    }
}

/// Name and version of a program at one end of the connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerInfo {
    /// Program name, 1 to 64 characters.
    pub name: String,
    /// Program version.
    pub version: Semver,
}

impl Validate for PeerInfo {
    fn validate(&self) -> Result<(), ContractError> {
        check::str_len("name", &self.name, 1, 64)
    }
}

/// Which binary frame types a client wants, or a server offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BinaryChannels {
    /// `PARTICLE_POSITIONS` frames.
    pub particle_positions: bool,
    /// `SURFACE_TOPOLOGY` frames.
    pub surface_topology: bool,
}

// ---------------------------------------------------------------------------------------------
// Client messages
// ---------------------------------------------------------------------------------------------

/// `data` of the client `hello`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientHello {
    /// Always `starkpel-ws`.
    pub protocol: ProtocolName,
    /// Versions the client can speak; 1 to 16 distinct values from 1.
    pub protocol_versions: Vec<u16>,
    /// The client program.
    pub client: PeerInfo,
    /// Role the client asks for.
    pub role: ConnectionRole,
    /// Binary frames the client wants.
    pub binary: BinaryChannels,
}

impl ClientHello {
    /// Whether the client offers the protocol version of this crate.
    #[must_use]
    pub fn supports_current_version(&self) -> bool {
        self.protocol_versions.contains(&PROTOCOL_VERSION)
    }
}

impl Validate for ClientHello {
    fn validate(&self) -> Result<(), ContractError> {
        check::min_items("protocol_versions", self.protocol_versions.len(), 1)?;
        check::max_items("protocol_versions", self.protocol_versions.len(), 16)?;
        check::unique("protocol_versions", &self.protocol_versions)?;
        check::ensure(
            self.protocol_versions.iter().all(|v| *v >= 1),
            "protocol_versions",
            "versions start at 1",
        )?;
        check::nested("client", &self.client)
    }
}

/// Body of a client message: `type` and `data` together.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientBody {
    /// First message of a connection.
    Hello(ClientHello),
    /// Simulated hand tracking.
    HandFrame(HandFrame),
    /// Simulated peripheral levels.
    PeripheralState(PeripheralInputs),
    /// A runtime command.
    Command(RuntimeCommand),
    /// Liveness probe, answered with `pong`.
    Ping,
}

impl ClientBody {
    /// The `type` member of the envelope.
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        match self {
            ClientBody::Hello(_) => "hello",
            ClientBody::HandFrame(_) => "hand_frame",
            ClientBody::PeripheralState(_) => "peripheral_state",
            ClientBody::Command(_) => "command",
            ClientBody::Ping => "ping",
        }
    }
}

/// The `type` values a client may send.
pub const CLIENT_MESSAGE_TYPES: [&str; 5] =
    ["hello", "hand_frame", "peripheral_state", "command", "ping"];

/// A text message from a client (`ws-client-message.schema.json`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClientMessage {
    /// Counter of text messages of this connection, from 0.
    pub seq: u64,
    /// Send time on the client clock, nanoseconds.
    pub t_ns: u64,
    /// Type and content.
    pub body: ClientBody,
}

impl Validate for ClientMessage {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("seq", self.seq)?;
        check::u53("t_ns", self.t_ns)?;
        match &self.body {
            ClientBody::Hello(data) => check::nested("data", data),
            ClientBody::HandFrame(data) => {
                check::nested("data", data)?;
                // Section 3 of the protocol: the sample cannot be newer than its message.
                check::ensure(
                    data.t_capture_ns <= self.t_ns,
                    "data.t_capture_ns",
                    "must not be later than t_ns",
                )
            }
            ClientBody::PeripheralState(data) => check::nested("data", data),
            ClientBody::Command(data) => check::nested("data", data),
            ClientBody::Ping => Ok(()),
        }
    }
}

fn write_envelope<S: Serializer, T: Serialize + ?Sized>(
    serializer: S,
    name: &'static str,
    type_name: &'static str,
    seq: u64,
    t_ns: u64,
    data: &T,
) -> Result<S::Ok, S::Error> {
    let mut envelope = serializer.serialize_struct(name, 4)?;
    envelope.serialize_field("type", type_name)?;
    envelope.serialize_field("seq", &seq)?;
    envelope.serialize_field("t_ns", &t_ns)?;
    envelope.serialize_field("data", data)?;
    envelope.end()
}

impl Serialize for ClientMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (name, ty, seq, t) = ("ClientMessage", self.body.type_name(), self.seq, self.t_ns);
        match &self.body {
            ClientBody::Hello(data) => write_envelope(serializer, name, ty, seq, t, data),
            ClientBody::HandFrame(data) => write_envelope(serializer, name, ty, seq, t, data),
            ClientBody::PeripheralState(data) => write_envelope(serializer, name, ty, seq, t, data),
            ClientBody::Command(data) => write_envelope(serializer, name, ty, seq, t, data),
            ClientBody::Ping => write_envelope(serializer, name, ty, seq, t, &Empty {}),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ClientWire {
    Hello {
        seq: u64,
        t_ns: u64,
        data: ClientHello,
    },
    HandFrame {
        seq: u64,
        t_ns: u64,
        data: HandFrame,
    },
    PeripheralState {
        seq: u64,
        t_ns: u64,
        data: PeripheralInputs,
    },
    Command {
        seq: u64,
        t_ns: u64,
        data: RuntimeCommand,
    },
    Ping {
        seq: u64,
        t_ns: u64,
        data: Empty,
    },
}

impl<'de> Deserialize<'de> for ClientMessage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (seq, t_ns, body) = match ClientWire::deserialize(deserializer)? {
            ClientWire::Hello { seq, t_ns, data } => (seq, t_ns, ClientBody::Hello(data)),
            ClientWire::HandFrame { seq, t_ns, data } => (seq, t_ns, ClientBody::HandFrame(data)),
            ClientWire::PeripheralState { seq, t_ns, data } => {
                (seq, t_ns, ClientBody::PeripheralState(data))
            }
            ClientWire::Command { seq, t_ns, data } => (seq, t_ns, ClientBody::Command(data)),
            ClientWire::Ping {
                seq,
                t_ns,
                data: Empty {},
            } => (seq, t_ns, ClientBody::Ping),
        };
        Ok(ClientMessage { seq, t_ns, body })
    }
}

// ---------------------------------------------------------------------------------------------
// Server messages: hello
// ---------------------------------------------------------------------------------------------

/// Which simulated inputs the runtime accepts over this protocol, and its input timings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputPolicy {
    /// `hand_frame` messages are consumed.
    pub hand_frames_accepted: bool,
    /// `peripheral_state` messages are consumed.
    pub peripheral_state_accepted: bool,
    /// Silence after which the simulated peripheral is considered lost, 100 to 60 000 ms.
    pub peripheral_timeout_ms: u32,
    /// Hold time that makes an auxiliary press a long press, 100 to 10 000 ms.
    pub aux_long_press_ms: u32,
    /// Time with the clutch released after which a tool is disarmed, 100 to 3 600 000 ms.
    pub disarm_after_clutch_released_ms: u32,
}

impl Validate for InputPolicy {
    fn validate(&self) -> Result<(), ContractError> {
        check::int_range(
            "peripheral_timeout_ms",
            self.peripheral_timeout_ms.into(),
            100,
            60_000,
        )?;
        check::int_range(
            "aux_long_press_ms",
            self.aux_long_press_ms.into(),
            100,
            10_000,
        )?;
        check::int_range(
            "disarm_after_clutch_released_ms",
            self.disarm_after_clutch_released_ms.into(),
            100,
            3_600_000,
        )
    }
}

/// Session policy announced in the server hello.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionPolicy {
    /// Whether a verified rehearsal ticket is needed to open a session.
    pub ticket_required: bool,
}

/// Summary of the loaded case in the server hello.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseSummary {
    /// Case identifier.
    pub case_id: CaseId,
    /// Case version, from 1.
    pub case_version: u32,
    /// SHA-256 of the manifest bytes.
    pub manifest_sha256: Sha256Hex,
    /// Title, 1 to 200 characters.
    pub title: String,
    /// Whether the case is synthetic.
    pub synthetic: bool,
    /// Whether the bundle signature was verified.
    pub signature_verified: bool,
    /// Number of phases of the motion sequence, 1 to 65 535.
    pub phase_count: u32,
    /// Duration of one cycle, 1 to 60 000 ms.
    pub cycle_duration_ms: u32,
    /// Whether the case has a deformable region.
    pub has_sim_region: bool,
    /// Phase used as rest state; present exactly when `has_sim_region` is true.
    #[serde(deserialize_with = "nullable")]
    pub rest_phase_index: Option<u32>,
}

impl Validate for CaseSummary {
    fn validate(&self) -> Result<(), ContractError> {
        check_case_version("case_version", self.case_version)?;
        check::str_len("title", &self.title, 1, 200)?;
        check::int_range("phase_count", self.phase_count.into(), 1, 65_535)?;
        check::int_range(
            "cycle_duration_ms",
            self.cycle_duration_ms.into(),
            1,
            60_000,
        )?;
        if let Some(index) = self.rest_phase_index {
            check::int_range("rest_phase_index", index.into(), 0, 65_534)?;
        }
        check::ensure(
            self.has_sim_region == self.rest_phase_index.is_some(),
            "rest_phase_index",
            "present exactly when has_sim_region is true",
        )
    }
}

/// Display description of the server hello.
///
/// `view_set` follows `view-set-description.schema.json`, whose typed model belongs to the
/// light-field crate; here it is carried as JSON. [`Validate`] only checks what the server
/// message schema adds: it is an object and its `quilt` is an object (never `null`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayInfo {
    /// A `view-set-description` document with a quilt layout.
    pub view_set: serde_json::Value,
}

impl Validate for DisplayInfo {
    fn validate(&self) -> Result<(), ContractError> {
        let object = self.view_set.as_object();
        check::ensure(object.is_some(), "view_set", "must be an object")?;
        let quilt_is_object = object
            .and_then(|o| o.get("quilt"))
            .is_some_and(serde_json::Value::is_object);
        check::ensure(quilt_is_object, "view_set.quilt", "must be an object")
    }
}

/// `data` of the server `hello`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerHello {
    /// Always `starkpel-ws`.
    pub protocol: ProtocolName,
    /// Always 1.
    pub protocol_version: ConstU32<1>,
    /// The runtime program.
    pub server: PeerInfo,
    /// Changes at every runtime start; ticks and times are only comparable within one value.
    pub runtime_boot_id: CanonicalUuid,
    /// Role granted to this connection.
    pub granted_role: ConnectionRole,
    /// Fixed simulation steps per second, 1 to 1000.
    pub tick_rate_hz: u32,
    /// Nominal `scene_state` rate, 1 to 240.
    pub frame_rate_hz: u32,
    /// Input policy.
    pub inputs: InputPolicy,
    /// Binary frames the server will send on this connection.
    pub binary: BinaryChannels,
    /// Session policy.
    pub session: SessionPolicy,
    /// Loaded case, if any.
    #[serde(deserialize_with = "nullable")]
    pub case: Option<CaseSummary>,
    /// Display description.
    pub display: DisplayInfo,
}

impl Validate for ServerHello {
    fn validate(&self) -> Result<(), ContractError> {
        check::nested("server", &self.server)?;
        check::int_range("tick_rate_hz", self.tick_rate_hz.into(), 1, 1000)?;
        check::int_range("frame_rate_hz", self.frame_rate_hz.into(), 1, 240)?;
        check::nested("inputs", &self.inputs)?;
        check::nested("case", &self.case)?;
        check::nested("display", &self.display)
    }
}

// ---------------------------------------------------------------------------------------------
// Server messages: scene_state
// ---------------------------------------------------------------------------------------------

/// Playback of the motion sequence.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaybackState {
    /// Whether the sequence advances.
    pub playing: bool,
    /// Phase position (fractional index).
    pub phase: f64,
    /// Speed factor, 0.05 to 4.
    pub speed: f64,
    /// Number of phases, 1 to 65 535.
    pub phase_count: u32,
}

impl Validate for PlaybackState {
    fn validate(&self) -> Result<(), ContractError> {
        check_phase("phase", self.phase)?;
        check::num_range("speed", self.speed, 0.05, 4.0)?;
        check::int_range("phase_count", self.phase_count.into(), 1, 65_535)
    }
}

/// State of the safety supervisor in a `scene_state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupervisorStatus {
    /// Current state.
    pub state: SupervisorState,
    /// Conditions that hold; no repeats.
    pub reasons: Vec<SupervisorReason>,
    /// Simulation quality in use.
    pub quality: Quality,
    /// Quality configured (the one in use can be lower while degraded).
    pub configured_quality: Quality,
    /// Whether gestures act on the scene.
    pub interaction_enabled: bool,
}

impl Validate for SupervisorStatus {
    fn validate(&self) -> Result<(), ContractError> {
        use SupervisorReason as R;
        use SupervisorState as S;
        check_reasons("reasons", &self.reasons)?;
        let has_any = |set: &[R]| self.reasons.iter().any(|r| set.contains(r));
        let missing_case_or_permit = [R::NoCaseLoaded, R::NoSessionPermit];
        let (ok, rule) = match self.state {
            S::Active => (
                self.reasons.is_empty(),
                "an active supervisor has no reasons",
            ),
            S::Degraded => (
                has_any(&[R::LatencyBudgetExceeded]),
                "degraded needs latency_budget_exceeded",
            ),
            S::Stopped => (
                has_any(&[R::StopAsserted, R::PeripheralLost]),
                "stopped needs stop_asserted or peripheral_lost",
            ),
            S::Paused => (
                has_any(&[R::TrackingLost, R::UserRequest, R::OperatorHandover]),
                "paused needs tracking_lost, user_request or operator_handover",
            ),
            S::Fault => (
                has_any(&[R::InternalError, R::SimUnstable, R::IntegrityIncident]),
                "fault needs internal_error, sim_unstable or integrity_incident",
            ),
            S::Idle => (
                has_any(&missing_case_or_permit),
                "idle needs no_case_loaded or no_session_permit",
            ),
            S::Ready => (
                !has_any(&missing_case_or_permit),
                "ready excludes no_case_loaded and no_session_permit",
            ),
        };
        check::ensure(ok, "reasons", rule)?;
        let interaction_allowed = matches!(self.state, S::Active | S::Degraded);
        check::ensure(
            interaction_allowed || !self.interaction_enabled,
            "interaction_enabled",
            "must be false unless the supervisor is active or degraded",
        )
    }
}

/// State of the rehearsal session in a `scene_state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionStatus {
    /// `none`, `authorized` or `active`.
    pub state: SessionState,
    /// Identifier of the running session; present exactly when `state` is `active`.
    #[serde(deserialize_with = "nullable")]
    pub session_id: Option<SessionId>,
    /// Ticket that grants the permit, if the permit comes from a ticket.
    #[serde(deserialize_with = "nullable")]
    pub ticket_id: Option<TicketId>,
    /// People who may operate; empty exactly when `state` is `none`.
    pub authorized_users: Vec<SessionUser>,
    /// Scope note of the ticket.
    #[serde(deserialize_with = "nullable")]
    pub scope_note: Option<String>,
    /// Whether the team confirmed the identity of the loaded case.
    pub case_identity_confirmed: bool,
    /// Who operates now.
    #[serde(deserialize_with = "nullable")]
    pub operator: Option<UserId>,
    /// Whether the baseline plan form was submitted in this session.
    pub plan_baseline_submitted: bool,
    /// Whether the final plan form was submitted in this session.
    pub plan_final_submitted: bool,
}

impl SessionStatus {
    /// The status without a session permit.
    pub const NONE: SessionStatus = SessionStatus {
        state: SessionState::None,
        session_id: None,
        ticket_id: None,
        authorized_users: Vec::new(),
        scope_note: None,
        case_identity_confirmed: false,
        operator: None,
        plan_baseline_submitted: false,
        plan_final_submitted: false,
    };
}

impl Validate for SessionStatus {
    fn validate(&self) -> Result<(), ContractError> {
        check::max_items("authorized_users", self.authorized_users.len(), 16)?;
        if let Some(note) = &self.scope_note {
            check::str_len("scope_note", note, 0, 1000)?;
        }
        if self.state == SessionState::Active {
            check::ensure(
                self.session_id.is_some(),
                "session_id",
                "required while active",
            )?;
            check::ensure(self.operator.is_some(), "operator", "required while active")?;
            check::ensure(
                self.case_identity_confirmed,
                "case_identity_confirmed",
                "must be true while active",
            )?;
        } else {
            check::ensure(
                self.session_id.is_none(),
                "session_id",
                "must be null without a session",
            )?;
            check::ensure(
                !self.plan_baseline_submitted,
                "plan_baseline_submitted",
                "must be false without a session",
            )?;
            check::ensure(
                !self.plan_final_submitted,
                "plan_final_submitted",
                "must be false without a session",
            )?;
        }
        if self.state == SessionState::None {
            check::ensure(
                self.ticket_id.is_none(),
                "ticket_id",
                "must be null without a permit",
            )?;
            check::ensure(
                self.authorized_users.is_empty(),
                "authorized_users",
                "must be empty without a permit",
            )?;
            check::ensure(
                self.scope_note.is_none(),
                "scope_note",
                "must be null without a permit",
            )?;
            check::ensure(
                !self.case_identity_confirmed,
                "case_identity_confirmed",
                "must be false without a permit",
            )?;
            check::ensure(
                self.operator.is_none(),
                "operator",
                "must be null without a permit",
            )
        } else {
            check::min_items("authorized_users", self.authorized_users.len(), 1)
        }
    }
}

/// Counters of the deformable simulation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimStatus {
    /// Whether the deformable region is being simulated.
    pub active: bool,
    /// Particles of the region.
    pub particle_count: u32,
    /// Tetrahedra of the region, removed ones included.
    pub tet_count: u32,
    /// Tetrahedra removed so far.
    pub removed_tet_count: u32,
    /// Version of the surface topology; changes when tissue is removed.
    pub topology_version: u32,
    /// Volume removed so far, mm3.
    pub removed_volume_mm3: f64,
    /// Fixed step, ms.
    pub dt_ms: f64,
    /// Wall time of the last step, ms.
    pub step_time_ms: f64,
    /// Solver substeps per step, 1 to 1024.
    pub substeps: u32,
    /// Grabs in progress, 0 to 2.
    pub grab_count: u32,
}

/// Largest volume a contract can carry, mm3.
const MAX_VOLUME_MM3: f64 = 1.0e12;

impl Validate for SimStatus {
    fn validate(&self) -> Result<(), ContractError> {
        check::num_range(
            "removed_volume_mm3",
            self.removed_volume_mm3,
            0.0,
            MAX_VOLUME_MM3,
        )?;
        check::num_range_excl_min("dt_ms", self.dt_ms, 0.0, 1000.0)?;
        check::num_range("step_time_ms", self.step_time_ms, 0.0, 60_000.0)?;
        check::int_range("substeps", self.substeps.into(), 1, 1024)?;
        check::int_range("grab_count", self.grab_count.into(), 0, 2)
    }
}

/// Recording of a take.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordingStatus {
    /// Whether a take is open.
    pub active: bool,
    /// Identifier of the open take; present exactly when `active`.
    #[serde(deserialize_with = "nullable")]
    pub take_id: Option<u64>,
    /// Label of the open take, if it has one.
    #[serde(deserialize_with = "nullable")]
    pub label: Option<String>,
}

impl RecordingStatus {
    /// No take open.
    pub const INACTIVE: RecordingStatus = RecordingStatus {
        active: false,
        take_id: None,
        label: None,
    };
}

impl Validate for RecordingStatus {
    fn validate(&self) -> Result<(), ContractError> {
        if let Some(id) = self.take_id {
            check::int_range("take_id", id, 1, crate::MAX_SAFE_INTEGER)?;
        }
        check::opt_str_len("label", &self.label, 1, 80)?;
        check::ensure(
            self.active == self.take_id.is_some(),
            "take_id",
            "present exactly while a take is open",
        )?;
        check::ensure(
            self.active || self.label.is_none(),
            "label",
            "must be null when no take is open",
        )
    }
}

/// A saved snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotInfo {
    /// Slot that holds it.
    pub slot: SnapshotSlot,
    /// Tick at which it was saved.
    pub tick: u64,
    /// Volume removed at that moment, mm3.
    pub removed_volume_mm3: f64,
}

impl Validate for SnapshotInfo {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("tick", self.tick)?;
        check::num_range(
            "removed_volume_mm3",
            self.removed_volume_mm3,
            0.0,
            MAX_VOLUME_MM3,
        )
    }
}

/// Undo and snapshot availability.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryStatus {
    /// Whether `undo` would do something.
    pub can_undo: bool,
    /// Saved snapshots, at most two.
    pub snapshots: Vec<SnapshotInfo>,
}

impl Validate for HistoryStatus {
    fn validate(&self) -> Result<(), ContractError> {
        check::max_items("snapshots", self.snapshots.len(), 2)?;
        check::each("snapshots", &self.snapshots)
    }
}

/// The hand frame a `scene_state` was computed from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputRef {
    /// `frame_id` of the frame.
    pub frame_id: u64,
    /// Its capture time on the runtime clock, nanoseconds.
    pub t_capture_ns: u64,
}

impl Validate for InputRef {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("frame_id", self.frame_id)?;
        check::u53("t_capture_ns", self.t_capture_ns)
    }
}

/// `data` of `scene_state`: the whole state a client needs to draw one frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneState {
    /// Fixed steps completed since the runtime started.
    pub tick: u64,
    /// Counter of `scene_state` frames produced.
    pub frame: u64,
    /// Function or rehearsal mode.
    pub mode: Mode,
    /// Selected tool.
    pub tool: Tool,
    /// Whether the (destructive) tool is armed.
    pub tool_armed: bool,
    /// Playback of the motion sequence.
    pub playback: PlaybackState,
    /// Safety supervisor.
    pub supervisor: SupervisorStatus,
    /// Rehearsal session.
    pub session: SessionStatus,
    /// Peripheral levels as the runtime sees them.
    pub peripheral: PeripheralInputs,
    /// Tracked hands, at most one per handedness.
    pub hands: Vec<Hand>,
    /// Gestures in progress (phases `start` and `update`), at most eight.
    pub gestures: Vec<GestureEvent>,
    /// Transform from the case frame to the table frame.
    pub model_transform: Transform,
    /// Cut plane in the table frame, if any.
    #[serde(deserialize_with = "nullable")]
    pub clip_plane: Option<Plane>,
    /// Measurements, at most 256.
    pub measurements: Vec<Measurement>,
    /// Annotations, at most 256.
    pub annotations: Vec<Annotation>,
    /// Deformable simulation.
    pub sim: SimStatus,
    /// Active warnings, at most 32.
    pub warnings: Vec<Warning>,
    /// Risk events waiting for acknowledgement, at most 64.
    pub pending_risks: Vec<RiskEvent>,
    /// Recording of a take.
    pub recording: RecordingStatus,
    /// Undo and snapshots.
    pub history: HistoryStatus,
    /// Hand frame this state was computed from, if any.
    #[serde(deserialize_with = "nullable")]
    pub input_ref: Option<InputRef>,
}

impl Validate for SceneState {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("tick", self.tick)?;
        check::u53("frame", self.frame)?;
        check::ensure(
            !self.tool_armed || self.tool.as_destructive().is_some(),
            "tool",
            "only resect and incise can be armed",
        )?;
        check::nested("playback", &self.playback)?;
        check::nested("supervisor", &self.supervisor)?;
        check::nested("session", &self.session)?;
        check::nested("peripheral", &self.peripheral)?;
        validate_hands("hands", &self.hands)?;
        check::max_items("gestures", self.gestures.len(), 8)?;
        check::each("gestures", &self.gestures)?;
        for (i, gesture) in self.gestures.iter().enumerate() {
            check::ensure(
                gesture.phase != GesturePhase::End,
                &format!("gestures[{i}].phase"),
                "a gesture in progress is in phase start or update",
            )?;
        }
        check::nested("model_transform", &self.model_transform)?;
        check::nested("clip_plane", &self.clip_plane)?;
        check::max_items("measurements", self.measurements.len(), 256)?;
        check::each("measurements", &self.measurements)?;
        check::max_items("annotations", self.annotations.len(), 256)?;
        check::each("annotations", &self.annotations)?;
        check::nested("sim", &self.sim)?;
        check::max_items("warnings", self.warnings.len(), 32)?;
        check::each("warnings", &self.warnings)?;
        check::max_items("pending_risks", self.pending_risks.len(), 64)?;
        check::each("pending_risks", &self.pending_risks)?;
        check::nested("recording", &self.recording)?;
        check::nested("history", &self.history)?;
        check::nested("input_ref", &self.input_ref)
    }
}

// ---------------------------------------------------------------------------------------------
// Server messages: latency_report, event, error, pong
// ---------------------------------------------------------------------------------------------

/// `data` of `latency_report`: one-second window of the latency pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LatencyReport {
    /// Start of the window, runtime clock, nanoseconds.
    pub window_start_ns: u64,
    /// End of the window.
    pub window_end_ns: u64,
    /// One summary per stage that had samples; at most seven.
    pub stages: Vec<LatencyStageSummary>,
    /// Targets in force.
    pub targets: LatencyTargets,
    /// Whether the runtime target held in this window; `None` without samples.
    #[serde(deserialize_with = "nullable")]
    pub runtime_target_met: Option<bool>,
    /// Fixed steps that overran their period, since the runtime started.
    pub tick_overruns: u64,
    /// `scene_state` frames emitted, since the runtime started.
    pub frames_emitted: u64,
}

impl Validate for LatencyReport {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("window_start_ns", self.window_start_ns)?;
        check::u53("window_end_ns", self.window_end_ns)?;
        check::max_items("stages", self.stages.len(), 7)?;
        check::each("stages", &self.stages)?;
        check::nested("targets", &self.targets)?;
        check::u53("tick_overruns", self.tick_overruns)?;
        check::u53("frames_emitted", self.frames_emitted)
    }
}

str_enum! {
    /// What happened to a risk event.
    pub enum RiskAction {
        Raised => "raised",
        Acknowledged => "acknowledged",
    }
}

str_enum! {
    /// What happened to a session.
    pub enum SessionAction {
        Started => "started",
        Ended => "ended",
    }
}

/// Extra data of an applied command (`event.command_result.result`).
///
/// Which members are present depends on the command: `state_sha256` for `snapshot save`
/// (`Some(None)` when the case has no deformable region), `take_id` for the recording
/// commands, `session_id` for `start_session` and `end_session`, and `record_count` plus
/// `last_record_sha256` for `end_session`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandResultData {
    /// Hash of the saved simulation state.
    #[serde(
        default,
        deserialize_with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub state_sha256: Option<Option<Sha256Hex>>,
    /// Take opened or closed.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub take_id: Option<u64>,
    /// Session started or ended.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub session_id: Option<SessionId>,
    /// Records of the closed session log.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub record_count: Option<u64>,
    /// Hash of the last line of the closed session log.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_record_sha256: Option<Sha256Hex>,
}

impl Validate for CommandResultData {
    fn validate(&self) -> Result<(), ContractError> {
        if let Some(id) = self.take_id {
            check::int_range("take_id", id, 1, crate::MAX_SAFE_INTEGER)?;
        }
        if let Some(count) = self.record_count {
            check::u53("record_count", count)?;
        }
        Ok(())
    }
}

/// Outcome of one command (`event` of kind `command_result`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandResult {
    /// Tick at which the command was evaluated.
    pub tick: u64,
    /// Where the command came from.
    pub origin: CommandOrigin,
    /// `seq` of the client message that carried it; `None` for other origins.
    #[serde(deserialize_with = "nullable")]
    pub ref_seq: Option<u64>,
    /// Command name.
    pub name: CommandName,
    /// Applied or rejected.
    pub status: CommandStatus,
    /// Why it was rejected; present exactly when rejected.
    #[serde(deserialize_with = "nullable")]
    pub reason: Option<CommandRejectReason>,
    /// Extra data of an applied command.
    #[serde(deserialize_with = "nullable")]
    pub result: Option<CommandResultData>,
}

impl Validate for CommandResult {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("tick", self.tick)?;
        if let Some(seq) = self.ref_seq {
            check::u53("ref_seq", seq)?;
        }
        check::nested("result", &self.result)?;
        match self.status {
            CommandStatus::Applied => check::ensure(
                self.reason.is_none(),
                "reason",
                "must be null for an applied command",
            ),
            CommandStatus::Rejected => {
                check::ensure(
                    self.reason.is_some(),
                    "reason",
                    "required for a rejected command",
                )?;
                check::ensure(
                    self.result.is_none(),
                    "result",
                    "must be null for a rejected command",
                )
            }
        }
    }
}

/// `data` of `event`, tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WsEvent {
    /// A gesture started, changed or ended.
    Gesture {
        /// The gesture event.
        gesture: GestureEvent,
    },
    /// The supervisor changed state.
    SupervisorTransition(SupervisorTransition),
    /// A warning was raised or cleared.
    Warning {
        /// Raised or cleared.
        action: RaisedCleared,
        /// The warning.
        warning: Warning,
    },
    /// A risk event was raised or acknowledged.
    Risk {
        /// Raised or acknowledged.
        action: RiskAction,
        /// Tick of the change.
        tick: u64,
        /// The risk event.
        risk: RiskEvent,
        /// Who acknowledged it; `None` when raised.
        #[serde(deserialize_with = "nullable")]
        acknowledged_by: Option<UserId>,
    },
    /// A session started or ended.
    Session {
        /// Started or ended.
        action: SessionAction,
        /// Tick of the change.
        tick: u64,
        /// The session.
        session_id: SessionId,
        /// Why it ended; present exactly when ended.
        #[serde(deserialize_with = "nullable")]
        reason: Option<SessionEndReason>,
    },
    /// The operator changed.
    OperatorChanged {
        /// Tick of the change.
        tick: u64,
        /// Previous operator, if there was one.
        #[serde(deserialize_with = "nullable")]
        from: Option<UserId>,
        /// New operator.
        to: UserId,
    },
    /// A destructive tool was armed or disarmed.
    ToolArming(ToolArming),
    /// A command was evaluated.
    CommandResult(CommandResult),
}

/// The `kind` values of [`WsEvent`].
pub const EVENT_KINDS: [&str; 8] = [
    "gesture",
    "supervisor_transition",
    "warning",
    "risk",
    "session",
    "operator_changed",
    "tool_arming",
    "command_result",
];

impl WsEvent {
    /// The `kind` member.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            WsEvent::Gesture { .. } => "gesture",
            WsEvent::SupervisorTransition(_) => "supervisor_transition",
            WsEvent::Warning { .. } => "warning",
            WsEvent::Risk { .. } => "risk",
            WsEvent::Session { .. } => "session",
            WsEvent::OperatorChanged { .. } => "operator_changed",
            WsEvent::ToolArming(_) => "tool_arming",
            WsEvent::CommandResult(_) => "command_result",
        }
    }
}

impl Validate for WsEvent {
    fn validate(&self) -> Result<(), ContractError> {
        match self {
            WsEvent::Gesture { gesture } => check::nested("gesture", gesture),
            WsEvent::SupervisorTransition(t) => t.validate(),
            WsEvent::Warning { warning, .. } => check::nested("warning", warning),
            WsEvent::Risk {
                action,
                tick,
                risk,
                acknowledged_by,
            } => {
                check::u53("tick", *tick)?;
                check::nested("risk", risk)?;
                check::ensure(
                    *action != RiskAction::Raised || acknowledged_by.is_none(),
                    "acknowledged_by",
                    "must be null when the risk is raised",
                )
            }
            WsEvent::Session {
                action,
                tick,
                reason,
                ..
            } => {
                check::u53("tick", *tick)?;
                check::ensure(
                    (*action == SessionAction::Ended) == reason.is_some(),
                    "reason",
                    "present exactly when the session ended",
                )
            }
            WsEvent::OperatorChanged { tick, .. } => check::u53("tick", *tick),
            WsEvent::ToolArming(a) => a.validate(),
            WsEvent::CommandResult(r) => r.validate(),
        }
    }
}

str_enum! {
    /// Codes of the server `error` message (`specs/ws-protocol.md`, section 4.2).
    pub enum WsErrorCode {
        InvalidJson => "invalid_json",
        InvalidMessage => "invalid_message",
        UnknownType => "unknown_type",
        UnsupportedVersion => "unsupported_version",
        HelloRequired => "hello_required",
        HelloTimeout => "hello_timeout",
        DuplicateHello => "duplicate_hello",
        NotPermitted => "not_permitted",
        InputNotAccepted => "input_not_accepted",
        MessageTooLarge => "message_too_large",
        RateLimited => "rate_limited",
        Internal => "internal",
    }
}

impl WsErrorCode {
    /// Whether the server closes the connection right after sending this error.
    #[must_use]
    pub const fn is_fatal(self) -> bool {
        matches!(
            self,
            WsErrorCode::UnsupportedVersion
                | WsErrorCode::HelloRequired
                | WsErrorCode::HelloTimeout
                | WsErrorCode::MessageTooLarge
                | WsErrorCode::RateLimited
                | WsErrorCode::Internal
        )
    }

    /// WebSocket close code that follows a fatal error; `None` for non-fatal ones.
    #[must_use]
    pub const fn close_code(self) -> Option<u16> {
        match self {
            WsErrorCode::UnsupportedVersion
            | WsErrorCode::HelloRequired
            | WsErrorCode::HelloTimeout
            | WsErrorCode::RateLimited => Some(1008),
            WsErrorCode::MessageTooLarge => Some(1009),
            WsErrorCode::Internal => Some(1011),
            WsErrorCode::InvalidJson
            | WsErrorCode::InvalidMessage
            | WsErrorCode::UnknownType
            | WsErrorCode::DuplicateHello
            | WsErrorCode::NotPermitted
            | WsErrorCode::InputNotAccepted => None,
        }
    }
}

/// `data` of the server `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WsError {
    /// Error code.
    pub code: WsErrorCode,
    /// Message for the log (English), 1 to 300 characters.
    pub message: String,
    /// `seq` of the client message that caused it, when known.
    #[serde(deserialize_with = "nullable")]
    pub ref_seq: Option<u64>,
    /// Whether the server closes the connection right after.
    pub fatal: bool,
}

impl WsError {
    /// Builds an error whose `fatal` member follows the table of the protocol. The message is
    /// truncated to 300 characters.
    #[must_use]
    pub fn new(code: WsErrorCode, message: &str, ref_seq: Option<u64>) -> Self {
        let message: String = if message.is_empty() {
            code.as_str().to_owned()
        } else {
            message.chars().take(300).collect()
        };
        Self {
            code,
            message,
            ref_seq,
            fatal: code.is_fatal(),
        }
    }
}

impl Validate for WsError {
    fn validate(&self) -> Result<(), ContractError> {
        check::str_len("message", &self.message, 1, 300)?;
        if let Some(seq) = self.ref_seq {
            check::u53("ref_seq", seq)?;
        }
        Ok(())
    }
}

/// `data` of `pong`: echoes the envelope of the `ping`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pong {
    /// `seq` of the ping.
    pub ping_seq: u64,
    /// `t_ns` of the ping (client clock).
    pub ping_t_ns: u64,
}

impl Validate for Pong {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("ping_seq", self.ping_seq)?;
        check::u53("ping_t_ns", self.ping_t_ns)
    }
}

/// Body of a server message: `type` and `data` together.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerBody {
    /// First message of a connection.
    Hello(Box<ServerHello>),
    /// Full state for one displayed frame.
    SceneState(Box<SceneState>),
    /// Latency summary, once per second.
    LatencyReport(LatencyReport),
    /// Something happened.
    Event(Box<WsEvent>),
    /// A client message was refused.
    Error(WsError),
    /// Answer to a `ping`.
    Pong(Pong),
}

impl ServerBody {
    /// The `type` member of the envelope.
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        match self {
            ServerBody::Hello(_) => "hello",
            ServerBody::SceneState(_) => "scene_state",
            ServerBody::LatencyReport(_) => "latency_report",
            ServerBody::Event(_) => "event",
            ServerBody::Error(_) => "error",
            ServerBody::Pong(_) => "pong",
        }
    }
}

/// The `type` values a server may send.
pub const SERVER_MESSAGE_TYPES: [&str; 6] = [
    "hello",
    "scene_state",
    "latency_report",
    "event",
    "error",
    "pong",
];

/// A text message from the runtime (`ws-server-message.schema.json`).
#[derive(Debug, Clone, PartialEq)]
pub struct ServerMessage {
    /// Counter of text messages of this connection, from 0, without gaps.
    pub seq: u64,
    /// Send time on the runtime clock, nanoseconds.
    pub t_ns: u64,
    /// Type and content.
    pub body: ServerBody,
}

impl Validate for ServerMessage {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("seq", self.seq)?;
        check::u53("t_ns", self.t_ns)?;
        match &self.body {
            ServerBody::Hello(data) => check::nested("data", data),
            ServerBody::SceneState(data) => check::nested("data", data),
            ServerBody::LatencyReport(data) => check::nested("data", data),
            ServerBody::Event(data) => check::nested("data", data),
            ServerBody::Error(data) => check::nested("data", data),
            ServerBody::Pong(data) => check::nested("data", data),
        }
    }
}

impl Serialize for ServerMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (name, ty, seq, t) = ("ServerMessage", self.body.type_name(), self.seq, self.t_ns);
        match &self.body {
            ServerBody::Hello(data) => write_envelope(serializer, name, ty, seq, t, data),
            ServerBody::SceneState(data) => write_envelope(serializer, name, ty, seq, t, data),
            ServerBody::LatencyReport(data) => write_envelope(serializer, name, ty, seq, t, data),
            ServerBody::Event(data) => write_envelope(serializer, name, ty, seq, t, data),
            ServerBody::Error(data) => write_envelope(serializer, name, ty, seq, t, data),
            ServerBody::Pong(data) => write_envelope(serializer, name, ty, seq, t, data),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ServerWire {
    Hello {
        seq: u64,
        t_ns: u64,
        data: Box<ServerHello>,
    },
    SceneState {
        seq: u64,
        t_ns: u64,
        data: Box<SceneState>,
    },
    LatencyReport {
        seq: u64,
        t_ns: u64,
        data: LatencyReport,
    },
    Event {
        seq: u64,
        t_ns: u64,
        data: Box<WsEvent>,
    },
    Error {
        seq: u64,
        t_ns: u64,
        data: WsError,
    },
    Pong {
        seq: u64,
        t_ns: u64,
        data: Pong,
    },
}

impl<'de> Deserialize<'de> for ServerMessage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (seq, t_ns, body) = match ServerWire::deserialize(deserializer)? {
            ServerWire::Hello { seq, t_ns, data } => (seq, t_ns, ServerBody::Hello(data)),
            ServerWire::SceneState { seq, t_ns, data } => (seq, t_ns, ServerBody::SceneState(data)),
            ServerWire::LatencyReport { seq, t_ns, data } => {
                (seq, t_ns, ServerBody::LatencyReport(data))
            }
            ServerWire::Event { seq, t_ns, data } => (seq, t_ns, ServerBody::Event(data)),
            ServerWire::Error { seq, t_ns, data } => (seq, t_ns, ServerBody::Error(data)),
            ServerWire::Pong { seq, t_ns, data } => (seq, t_ns, ServerBody::Pong(data)),
        };
        Ok(ServerMessage { seq, t_ns, body })
    }
}

// ---------------------------------------------------------------------------------------------
// Decoding with the error mapping of the protocol
// ---------------------------------------------------------------------------------------------

/// Why a client text frame is refused, with the data the server needs to answer with `error`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{code}: {message}")]
pub struct ClientFrameError {
    /// Error code to send back.
    pub code: WsErrorCode,
    /// Detail for the log.
    pub message: String,
    /// `seq` of the offending message, when it could be read.
    pub ref_seq: Option<u64>,
}

impl ClientFrameError {
    fn new(code: WsErrorCode, message: impl Into<String>, ref_seq: Option<u64>) -> Self {
        Self {
            code,
            message: message.into(),
            ref_seq,
        }
    }

    /// The `error` data to send to the client.
    #[must_use]
    pub fn to_ws_error(&self) -> WsError {
        WsError::new(self.code, &self.message, self.ref_seq)
    }
}

/// Reads the envelope `seq` for `ref_seq`, if it is a usable integer.
fn envelope_seq(document: &strict_json::Value) -> Option<u64> {
    document
        .get("seq")
        .and_then(strict_json::Value::as_number)
        .and_then(strict_json::Number::as_u64_value)
        .filter(|seq| *seq <= crate::MAX_SAFE_INTEGER)
}

/// Decodes a text frame received from a client, applying the checks of the protocol in order:
/// size (`message_too_large`), strict JSON (`invalid_json`), known `type` (`unknown_type`) and
/// conformance to the contract (`invalid_message`), which includes `t_capture_ns > t_ns` in a
/// `hand_frame`.
///
/// Connection state (hello first, roles, accepted inputs, rate limits) is the server's job.
pub fn decode_client_frame(frame: &[u8]) -> Result<ClientMessage, ClientFrameError> {
    use WsErrorCode as C;
    if frame.len() > MAX_CLIENT_TEXT_MESSAGE_BYTES {
        return Err(ClientFrameError::new(
            C::MessageTooLarge,
            format!(
                "{} bytes exceed the limit of {MAX_CLIENT_TEXT_MESSAGE_BYTES}",
                frame.len()
            ),
            None,
        ));
    }
    let document = strict_json::parse(frame)
        .map_err(|e| ClientFrameError::new(C::InvalidJson, e.to_string(), None))?;
    let ref_seq = envelope_seq(&document);
    if !document.is_object() {
        return Err(ClientFrameError::new(
            C::InvalidMessage,
            "the message is not an object",
            None,
        ));
    }
    match document.get("type").map(strict_json::Value::as_str) {
        None => {
            return Err(ClientFrameError::new(
                C::InvalidMessage,
                "missing member `type`",
                ref_seq,
            ))
        }
        Some(None) => {
            return Err(ClientFrameError::new(
                C::InvalidMessage,
                "`type` is not a string",
                ref_seq,
            ))
        }
        Some(Some(name)) if !CLIENT_MESSAGE_TYPES.contains(&name) => {
            return Err(ClientFrameError::new(
                C::UnknownType,
                "unknown message type",
                ref_seq,
            ));
        }
        Some(Some(_)) => {}
    }
    let message: ClientMessage = strict_json::from_value(&document)
        .map_err(|e| ClientFrameError::new(C::InvalidMessage, e.to_string(), ref_seq))?;
    message
        .validate()
        .map_err(|e| ClientFrameError::new(C::InvalidMessage, e.to_string(), ref_seq))?;
    Ok(message)
}

/// Result of decoding a server text frame on the client side.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerFrame {
    /// A message this crate understands.
    Message(ServerMessage),
    /// A `type` this client does not know: the protocol says to ignore it and carry on.
    UnknownType(String),
    /// An `event` whose `kind` this client does not know: ignore it and carry on.
    UnknownEventKind(String),
}

/// Why a server text frame cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ServerFrameError {
    /// Not strict JSON.
    #[error("not strict JSON: {0}")]
    Json(String),
    /// JSON that does not follow the contract.
    #[error("does not follow the contract: {0}")]
    Contract(String),
}

/// Decodes a text frame received from the runtime. Unknown message types and unknown event
/// kinds are reported as such instead of as errors, because clients must ignore them
/// (`specs/ws-protocol.md`, section 10).
pub fn decode_server_frame(frame: &[u8]) -> Result<ServerFrame, ServerFrameError> {
    let document = strict_json::parse(frame).map_err(|e| ServerFrameError::Json(e.to_string()))?;
    let Some(type_name) = document.get("type").and_then(strict_json::Value::as_str) else {
        return Err(ServerFrameError::Contract(
            "missing string member `type`".to_owned(),
        ));
    };
    if !SERVER_MESSAGE_TYPES.contains(&type_name) {
        return Ok(ServerFrame::UnknownType(type_name.to_owned()));
    }
    if type_name == "event" {
        let kind = document
            .get("data")
            .and_then(|data| data.get("kind"))
            .and_then(strict_json::Value::as_str);
        if let Some(kind) = kind {
            if !EVENT_KINDS.contains(&kind) {
                return Ok(ServerFrame::UnknownEventKind(kind.to_owned()));
            }
        }
    }
    let message: ServerMessage = strict_json::from_value(&document)
        .map_err(|e| ServerFrameError::Contract(e.to_string()))?;
    message
        .validate()
        .map_err(|e| ServerFrameError::Contract(e.to_string()))?;
    Ok(ServerFrame::Message(message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn client(value: serde_json::Value) -> Result<ClientMessage, ClientFrameError> {
        decode_client_frame(value.to_string().as_bytes())
    }

    fn ping(seq: u64) -> serde_json::Value {
        json!({"type": "ping", "seq": seq, "t_ns": 10, "data": {}})
    }

    fn supervisor(
        state: SupervisorState,
        reasons: &[SupervisorReason],
        enabled: bool,
    ) -> SupervisorStatus {
        SupervisorStatus {
            state,
            reasons: reasons.to_vec(),
            quality: Quality::Medium,
            configured_quality: Quality::Medium,
            interaction_enabled: enabled,
        }
    }

    #[test]
    fn client_envelope_round_trip() {
        let message = client(ping(4)).unwrap();
        assert_eq!(
            message,
            ClientMessage {
                seq: 4,
                t_ns: 10,
                body: ClientBody::Ping
            }
        );
        assert_eq!(
            serde_json::to_string(&message).unwrap(),
            r#"{"type":"ping","seq":4,"t_ns":10,"data":{}}"#
        );
        let command = ClientMessage {
            seq: 5,
            t_ns: 11,
            body: ClientBody::Command(RuntimeCommand::Undo {}),
        };
        let text = serde_json::to_string(&command).unwrap();
        assert_eq!(
            text,
            r#"{"type":"command","seq":5,"t_ns":11,"data":{"name":"undo","params":{}}}"#
        );
        assert_eq!(decode_client_frame(text.as_bytes()).unwrap(), command);
    }

    #[test]
    fn client_frame_errors_follow_the_protocol_table() {
        use WsErrorCode as C;
        let code = |r: Result<ClientMessage, ClientFrameError>| r.unwrap_err().code;

        let big = vec![b' '; MAX_CLIENT_TEXT_MESSAGE_BYTES + 1];
        let err = decode_client_frame(&big).unwrap_err();
        assert_eq!(err.code, C::MessageTooLarge);
        assert!(err.to_ws_error().fatal);

        assert_eq!(code(decode_client_frame(b"{")), C::InvalidJson);
        assert_eq!(code(decode_client_frame(b"\xEF\xBB\xBF{}")), C::InvalidJson);
        assert_eq!(code(decode_client_frame(b"\xff")), C::InvalidJson);
        assert_eq!(
            code(decode_client_frame(
                br#"{"type":"ping","seq":1,"seq":2,"t_ns":0,"data":{}}"#
            )),
            C::InvalidJson
        );
        assert_eq!(
            code(decode_client_frame(
                br#"{"type":"ping","seq":1,"t_ns":NaN,"data":{}}"#
            )),
            C::InvalidJson
        );

        assert_eq!(code(decode_client_frame(b"[]")), C::InvalidMessage);
        assert_eq!(
            code(client(json!({"seq": 1, "t_ns": 0, "data": {}}))),
            C::InvalidMessage
        );
        assert_eq!(
            code(client(json!({"type": 7, "seq": 1, "t_ns": 0, "data": {}}))),
            C::InvalidMessage
        );

        let err = client(json!({"type": "teleport", "seq": 9, "t_ns": 0, "data": {}})).unwrap_err();
        assert_eq!((err.code, err.ref_seq), (C::UnknownType, Some(9)));
        assert!(!err.to_ws_error().fatal);

        // Schema violations of a known type.
        let err =
            client(json!({"type": "ping", "seq": 3, "t_ns": 0, "data": {"x": 1}})).unwrap_err();
        assert_eq!((err.code, err.ref_seq), (C::InvalidMessage, Some(3)));
        assert_eq!(
            code(client(json!({"type": "ping", "t_ns": 0, "data": {}}))),
            C::InvalidMessage
        );
        assert_eq!(
            code(client(
                json!({"type": "ping", "seq": 1, "t_ns": 0, "data": {}, "extra": 1})
            )),
            C::InvalidMessage
        );
        assert_eq!(
            code(client(
                json!({"type": "ping", "seq": -1, "t_ns": 0, "data": {}})
            )),
            C::InvalidMessage
        );
        assert_eq!(
            code(client(
                json!({"type": "ping", "seq": 9_007_199_254_740_992u64, "t_ns": 0, "data": {}})
            )),
            C::InvalidMessage
        );
        assert_eq!(
            code(client(json!({"type": "command", "seq": 1, "t_ns": 0,
                "data": {"name": "self_destruct", "params": {}}}))),
            C::InvalidMessage
        );
        assert_eq!(
            code(client(
                json!({"type": "peripheral_state", "seq": 1, "t_ns": 0, "data": {
                "connected": false, "clutch_pressed": true, "stop_asserted": true, "aux_pressed": false}})
            )),
            C::InvalidMessage
        );
    }

    #[test]
    fn hand_frame_cannot_be_newer_than_its_message() {
        let frame = |t_ns: u64, t_capture_ns: u64| {
            json!({"type": "hand_frame", "seq": 2, "t_ns": t_ns, "data": {
                "frame_id": 1, "t_capture_ns": t_capture_ns, "source": "sim.ws", "hands": []}})
        };
        assert!(client(frame(100, 100)).is_ok());
        assert!(client(frame(100, 40)).is_ok());
        let err = client(frame(100, 101)).unwrap_err();
        assert_eq!(err.code, WsErrorCode::InvalidMessage);
        assert!(err.message.contains("t_capture_ns"), "{err}");
    }

    #[test]
    fn client_hello_rules() {
        let hello = |versions: serde_json::Value| {
            json!({"type": "hello", "seq": 0, "t_ns": 0, "data": {
                "protocol": "starkpel-ws", "protocol_versions": versions,
                "client": {"name": "test-client", "version": "0.1.0"},
                "role": "controller",
                "binary": {"particle_positions": true, "surface_topology": false}}})
        };
        let message = client(hello(json!([1, 2]))).unwrap();
        let ClientBody::Hello(data) = &message.body else {
            panic!("not a hello");
        };
        assert!(data.supports_current_version());
        // A hello without version 1 is well formed; refusing it is the server's decision.
        let ClientBody::Hello(data) = client(hello(json!([2]))).unwrap().body else {
            panic!("not a hello");
        };
        assert!(!data.supports_current_version());
        for bad in [json!([]), json!([1, 1]), json!([0]), json!([65_536])] {
            assert_eq!(
                client(hello(bad)).unwrap_err().code,
                WsErrorCode::InvalidMessage
            );
        }
        let mut wrong_protocol = hello(json!([1]));
        wrong_protocol["data"]["protocol"] = json!("other-ws");
        assert_eq!(
            client(wrong_protocol).unwrap_err().code,
            WsErrorCode::InvalidMessage
        );
    }

    #[test]
    fn supervisor_status_rules() {
        use SupervisorReason as R;
        use SupervisorState as S;
        let ok = [
            supervisor(S::Active, &[], true),
            supervisor(S::Degraded, &[R::LatencyBudgetExceeded], true),
            supervisor(S::Stopped, &[R::StopAsserted], false),
            supervisor(S::Stopped, &[R::PeripheralLost, R::TrackingLost], false),
            supervisor(S::Paused, &[R::OperatorHandover], false),
            supervisor(S::Fault, &[R::SimUnstable], false),
            supervisor(S::Idle, &[R::NoSessionPermit, R::StopAsserted], false),
            supervisor(S::Ready, &[], false),
            supervisor(S::Ready, &[R::StopAsserted], false),
        ];
        for status in ok {
            assert!(status.validate().is_ok(), "{status:?}");
        }
        let bad = [
            (supervisor(S::Active, &[R::TrackingLost], true), "reasons"),
            (supervisor(S::Degraded, &[], true), "reasons"),
            (supervisor(S::Stopped, &[R::TrackingLost], false), "reasons"),
            (supervisor(S::Paused, &[R::StopAsserted], false), "reasons"),
            (supervisor(S::Fault, &[], false), "reasons"),
            (supervisor(S::Idle, &[], false), "reasons"),
            (supervisor(S::Ready, &[R::NoCaseLoaded], false), "reasons"),
            (
                supervisor(S::Stopped, &[R::StopAsserted], true),
                "interaction_enabled",
            ),
            (supervisor(S::Ready, &[], true), "interaction_enabled"),
            (
                supervisor(S::Paused, &[R::UserRequest, R::UserRequest], false),
                "reasons",
            ),
        ];
        for (status, path) in bad {
            assert_eq!(status.validate().unwrap_err().path, path, "{status:?}");
        }
    }

    #[test]
    fn session_status_rules() {
        let user = SessionUser {
            user_id: UserId::new("u-1").unwrap(),
            role: crate::common::SessionRole::Surgeon,
        };
        assert!(SessionStatus::NONE.validate().is_ok());
        let authorized = SessionStatus {
            state: SessionState::Authorized,
            authorized_users: vec![user.clone()],
            ..SessionStatus::NONE
        };
        assert!(authorized.validate().is_ok());
        let active = SessionStatus {
            state: SessionState::Active,
            session_id: Some(SessionId::random()),
            operator: Some(user.user_id.clone()),
            case_identity_confirmed: true,
            plan_baseline_submitted: true,
            ..authorized.clone()
        };
        assert!(active.validate().is_ok());

        let no_operator = SessionStatus {
            operator: None,
            ..active.clone()
        };
        assert_eq!(no_operator.validate().unwrap_err().path, "operator");
        let none_with_users = SessionStatus {
            authorized_users: vec![user],
            ..SessionStatus::NONE
        };
        assert_eq!(
            none_with_users.validate().unwrap_err().path,
            "authorized_users"
        );
        let authorized_without_users = SessionStatus {
            authorized_users: vec![],
            ..authorized.clone()
        };
        assert_eq!(
            authorized_without_users.validate().unwrap_err().path,
            "authorized_users"
        );
        let plan_without_session = SessionStatus {
            plan_final_submitted: true,
            ..authorized
        };
        assert_eq!(
            plan_without_session.validate().unwrap_err().path,
            "plan_final_submitted"
        );
    }

    #[test]
    fn recording_and_command_result_rules() {
        assert!(RecordingStatus::INACTIVE.validate().is_ok());
        let open = RecordingStatus {
            active: true,
            take_id: Some(1),
            label: None,
        };
        assert!(open.validate().is_ok());
        let without_take = RecordingStatus {
            active: true,
            take_id: None,
            label: None,
        };
        assert_eq!(without_take.validate().unwrap_err().path, "take_id");
        let label_while_closed = RecordingStatus {
            active: false,
            take_id: None,
            label: Some("take".to_owned()),
        };
        assert_eq!(label_while_closed.validate().unwrap_err().path, "label");

        let applied = CommandResult {
            tick: 9,
            origin: CommandOrigin::Ws,
            ref_seq: Some(3),
            name: CommandName::Snapshot,
            status: CommandStatus::Applied,
            reason: None,
            result: Some(CommandResultData {
                state_sha256: Some(None),
                ..CommandResultData::default()
            }),
        };
        assert!(applied.validate().is_ok());
        let text = serde_json::to_string(&applied).unwrap();
        assert!(
            text.ends_with(r#""reason":null,"result":{"state_sha256":null}}"#),
            "{text}"
        );
        assert_eq!(
            serde_json::from_str::<CommandResult>(&text).unwrap(),
            applied
        );

        let rejected_without_reason = CommandResult {
            status: CommandStatus::Rejected,
            result: None,
            ..applied.clone()
        };
        assert_eq!(
            rejected_without_reason.validate().unwrap_err().path,
            "reason"
        );
        let rejected_with_result = CommandResult {
            status: CommandStatus::Rejected,
            reason: Some(CommandRejectReason::NoSession),
            ..applied.clone()
        };
        assert_eq!(rejected_with_result.validate().unwrap_err().path, "result");
        let applied_with_reason = CommandResult {
            reason: Some(CommandRejectReason::NoSession),
            ..applied
        };
        assert_eq!(applied_with_reason.validate().unwrap_err().path, "reason");
    }

    #[test]
    fn server_events_round_trip_with_their_kind() {
        let events = [
            WsEvent::SupervisorTransition(SupervisorTransition {
                tick: 4,
                from: SupervisorState::Ready,
                to: SupervisorState::Active,
                reasons: vec![],
            }),
            WsEvent::ToolArming(ToolArming {
                tick: 5,
                tool: crate::common::DestructiveTool::Resect,
                armed: true,
                cause: crate::common::ArmingCause::Command,
            }),
            WsEvent::OperatorChanged {
                tick: 6,
                from: None,
                to: UserId::new("u-2").unwrap(),
            },
            WsEvent::Session {
                action: SessionAction::Ended,
                tick: 7,
                session_id: SessionId::random(),
                reason: Some(SessionEndReason::Completed),
            },
        ];
        for (i, event) in events.into_iter().enumerate() {
            let kind = event.kind();
            assert!(EVENT_KINDS.contains(&kind));
            let message = ServerMessage {
                seq: i as u64,
                t_ns: 1000,
                body: ServerBody::Event(Box::new(event)),
            };
            assert!(message.validate().is_ok());
            let text = serde_json::to_string(&message).unwrap();
            assert!(
                text.starts_with(&format!(
                    r#"{{"type":"event","seq":{i},"t_ns":1000,"data":{{"kind":"{kind}","#
                )),
                "{text}"
            );
            assert_eq!(
                decode_server_frame(text.as_bytes()).unwrap(),
                ServerFrame::Message(message)
            );
        }
    }

    #[test]
    fn event_rules() {
        let started_with_reason = WsEvent::Session {
            action: SessionAction::Started,
            tick: 1,
            session_id: SessionId::random(),
            reason: Some(SessionEndReason::Fault),
        };
        assert_eq!(started_with_reason.validate().unwrap_err().path, "reason");
        let ended_without_reason = WsEvent::Session {
            action: SessionAction::Ended,
            tick: 1,
            session_id: SessionId::random(),
            reason: None,
        };
        assert_eq!(ended_without_reason.validate().unwrap_err().path, "reason");
        // An unknown member next to the tag is refused, also for newtype variants.
        let text = r#"{"kind":"tool_arming","tick":1,"tool":"resect","armed":true,"cause":"command","x":1}"#;
        assert!(serde_json::from_str::<WsEvent>(text).is_err());
        let text =
            r#"{"kind":"tool_arming","tick":1,"tool":"resect","armed":true,"cause":"command"}"#;
        assert!(serde_json::from_str::<WsEvent>(text).is_ok());
    }

    #[test]
    fn clients_ignore_unknown_types_and_event_kinds() {
        let unknown_type = json!({"type": "haptics", "seq": 1, "t_ns": 2, "data": {"x": 1}});
        assert_eq!(
            decode_server_frame(unknown_type.to_string().as_bytes()).unwrap(),
            ServerFrame::UnknownType("haptics".to_owned())
        );
        let unknown_kind =
            json!({"type": "event", "seq": 1, "t_ns": 2, "data": {"kind": "confetti"}});
        assert_eq!(
            decode_server_frame(unknown_kind.to_string().as_bytes()).unwrap(),
            ServerFrame::UnknownEventKind("confetti".to_owned())
        );
        let pong =
            json!({"type": "pong", "seq": 1, "t_ns": 2, "data": {"ping_seq": 0, "ping_t_ns": 1}});
        assert_eq!(
            decode_server_frame(pong.to_string().as_bytes()).unwrap(),
            ServerFrame::Message(ServerMessage {
                seq: 1,
                t_ns: 2,
                body: ServerBody::Pong(Pong {
                    ping_seq: 0,
                    ping_t_ns: 1
                }),
            })
        );
        assert!(matches!(
            decode_server_frame(b"{"),
            Err(ServerFrameError::Json(_))
        ));
        assert!(matches!(
            decode_server_frame(b"{}"),
            Err(ServerFrameError::Contract(_))
        ));
        let broken = json!({"type": "pong", "seq": 1, "t_ns": 2, "data": {"ping_seq": 0}});
        assert!(matches!(
            decode_server_frame(broken.to_string().as_bytes()),
            Err(ServerFrameError::Contract(_))
        ));
    }

    #[test]
    fn error_codes_follow_the_fatal_column() {
        let fatal: Vec<_> = WsErrorCode::ALL.iter().filter(|c| c.is_fatal()).collect();
        assert_eq!(fatal.len(), 6);
        for &code in WsErrorCode::ALL {
            assert_eq!(code.is_fatal(), code.close_code().is_some());
            let error = WsError::new(code, "", None);
            assert_eq!(error.fatal, code.is_fatal());
            assert!(error.validate().is_ok());
        }
        assert_eq!(WsErrorCode::MessageTooLarge.close_code(), Some(1009));
        assert_eq!(WsErrorCode::Internal.close_code(), Some(1011));
        assert_eq!(WsErrorCode::HelloTimeout.close_code(), Some(1008));
        let long = WsError::new(WsErrorCode::InvalidMessage, &"x".repeat(1000), Some(2));
        assert_eq!(long.message.chars().count(), 300);
        assert!(long.validate().is_ok());
    }

    #[test]
    fn display_needs_a_quilt_object() {
        let ok = DisplayInfo {
            view_set: json!({"quilt": {"columns": 8}}),
        };
        assert!(ok.validate().is_ok());
        for bad in [json!({"quilt": null}), json!({}), json!([]), json!(null)] {
            let display = DisplayInfo { view_set: bad };
            assert!(display.validate().is_err());
        }
    }
}
