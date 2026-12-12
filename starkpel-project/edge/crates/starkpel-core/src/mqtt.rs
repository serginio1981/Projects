//! MQTT link with the control plane (`specs/mqtt-topics.md`): topics, envelope, data of every
//! topic and the receiver rules.
//!
//! This module has no network code. It builds and parses topic names, (de)serializes the
//! messages and decides what a receiver must do with a payload ([`receive`]). The MQTT client
//! and the retry/queue policies live in the device agent.

use std::collections::BTreeMap;
use std::fmt;

use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::common::{
    check_case_version, CaseRef, Channel, LatencyStageSummary, LatencyTargets, Quality,
    RaisedCleared, RuntimeState, SessionEndReason, Severity,
};
use crate::crypto::{Sha256Hex, SignedEnvelope, TicketError};
use crate::error::{check, ContractError, Validate};
use crate::ids::{CanonicalUuid, CaseId, DeviceId, Semver, SessionId, TenantId, TicketId, UserId};
use crate::serde_util::{nullable, optional};
use crate::strict_json;
use crate::time::Timestamp;

// ---------------------------------------------------------------------------------------------
// Transport parameters
// ---------------------------------------------------------------------------------------------

/// First two levels of every topic of contract version 1.
pub const TOPIC_ROOT: &str = "starkpel/v1";

/// Quality of service of every publication and subscription.
pub const QOS: u8 = 1;

/// Keep-alive in seconds (provisional design value of the contract).
pub const KEEP_ALIVE_S: u16 = 30;

/// Largest payload a sender may publish and a receiver accepts, in bytes (provisional design
/// value of the contract).
pub const MAX_PAYLOAD_BYTES: usize = 65_536;

/// Longest topic of the contract in bytes: `starkpel/v1/` (12) + tenant (64) + `/devices/` (9)
/// + device (64) + `/cmd/req/` (9) + UUID (36).
pub const MAX_TOPIC_BYTES: usize = 194;

/// Longest text allowed in `detail.message` and `desired_error.message`, in characters.
pub const MAX_MESSAGE_CHARS: usize = 300;

// ---------------------------------------------------------------------------------------------
// Topics
// ---------------------------------------------------------------------------------------------

str_enum! {
    /// Value of the envelope member `schema`: `<name>/<major version>`.
    pub enum SchemaId {
        Presence => "presence/1",
        ShadowDesired => "shadow-desired/1",
        ShadowReported => "shadow-reported/1",
        TelemetryMetrics => "telemetry-metrics/1",
        TelemetryLatency => "telemetry-latency/1",
        DeviceEvent => "device-event/1",
        CommandRequest => "command-request/1",
        CommandResponse => "command-response/1",
    }
}

/// Who publishes on a topic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Published by the table, consumed by the control-plane bridge.
    DeviceToCloud,
    /// Published by the control-plane bridge, consumed by the table.
    CloudToDevice,
}

/// A topic under the prefix of one device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TopicKind {
    /// `P/presence`
    Presence,
    /// `P/state/reported`
    StateReported,
    /// `P/state/desired`
    StateDesired,
    /// `P/telemetry/metrics`
    TelemetryMetrics,
    /// `P/telemetry/latency`
    TelemetryLatency,
    /// `P/events`
    Events,
    /// `P/cmd/req/{cmd_id}`
    CommandRequest(CanonicalUuid),
    /// `P/cmd/res/{cmd_id}`
    CommandResponse(CanonicalUuid),
}

impl TopicKind {
    /// The only `schema` value allowed on this topic.
    #[must_use]
    pub const fn schema(&self) -> SchemaId {
        match self {
            TopicKind::Presence => SchemaId::Presence,
            TopicKind::StateReported => SchemaId::ShadowReported,
            TopicKind::StateDesired => SchemaId::ShadowDesired,
            TopicKind::TelemetryMetrics => SchemaId::TelemetryMetrics,
            TopicKind::TelemetryLatency => SchemaId::TelemetryLatency,
            TopicKind::Events => SchemaId::DeviceEvent,
            TopicKind::CommandRequest(_) => SchemaId::CommandRequest,
            TopicKind::CommandResponse(_) => SchemaId::CommandResponse,
        }
    }

    /// Whether messages on this topic are published with the retain flag. Commands are never
    /// retained: a retained command would be delivered again on every reconnection.
    #[must_use]
    pub const fn retained(&self) -> bool {
        matches!(
            self,
            TopicKind::Presence | TopicKind::StateReported | TopicKind::StateDesired
        )
    }

    /// Who publishes on this topic.
    #[must_use]
    pub const fn direction(&self) -> Direction {
        match self {
            TopicKind::StateDesired | TopicKind::CommandRequest(_) => Direction::CloudToDevice,
            _ => Direction::DeviceToCloud,
        }
    }

    /// The command identifier carried by the topic, for the two command topics.
    #[must_use]
    pub const fn cmd_id(&self) -> Option<CanonicalUuid> {
        match self {
            TopicKind::CommandRequest(id) | TopicKind::CommandResponse(id) => Some(*id),
            _ => None,
        }
    }

    /// The levels after the device prefix, without a leading slash.
    #[must_use]
    pub fn suffix(&self) -> String {
        match self {
            TopicKind::Presence => "presence".to_owned(),
            TopicKind::StateReported => "state/reported".to_owned(),
            TopicKind::StateDesired => "state/desired".to_owned(),
            TopicKind::TelemetryMetrics => "telemetry/metrics".to_owned(),
            TopicKind::TelemetryLatency => "telemetry/latency".to_owned(),
            TopicKind::Events => "events".to_owned(),
            TopicKind::CommandRequest(id) => format!("cmd/req/{id}"),
            TopicKind::CommandResponse(id) => format!("cmd/res/{id}"),
        }
    }

    fn from_levels(levels: &[&str]) -> Result<Self, TopicError> {
        let cmd_id = |text: &str| CanonicalUuid::parse(text).map_err(|_| TopicError::CommandId);
        match levels {
            ["presence"] => Ok(TopicKind::Presence),
            ["state", "reported"] => Ok(TopicKind::StateReported),
            ["state", "desired"] => Ok(TopicKind::StateDesired),
            ["telemetry", "metrics"] => Ok(TopicKind::TelemetryMetrics),
            ["telemetry", "latency"] => Ok(TopicKind::TelemetryLatency),
            ["events"] => Ok(TopicKind::Events),
            ["cmd", "req", id] => cmd_id(id).map(TopicKind::CommandRequest),
            ["cmd", "res", id] => cmd_id(id).map(TopicKind::CommandResponse),
            _ => Err(TopicError::Unknown),
        }
    }
}

/// Why a topic name is not one of the contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum TopicError {
    /// Longer than [`MAX_TOPIC_BYTES`].
    #[error("topic is longer than the longest topic of the contract")]
    TooLong,
    /// Does not have the form `starkpel/v1/<tenant>/devices/<device>/...`.
    #[error("topic does not start with `starkpel/v1/<tenant>/devices/<device>/`")]
    Prefix,
    /// The tenant level is not a `topic_id`.
    #[error("the tenant level is not a valid identifier")]
    Tenant,
    /// The device level is not a `topic_id`.
    #[error("the device level is not a valid identifier")]
    Device,
    /// The levels after the device prefix are not a topic of version 1.
    #[error("unknown topic under the device prefix")]
    Unknown,
    /// The command identifier level is not a canonical lower-case UUID.
    #[error("the command identifier level is not a canonical lower-case UUID")]
    CommandId,
    /// A well-formed topic of another tenant or device.
    #[error("topic belongs to another tenant or device")]
    Foreign,
}

/// A topic name split into its parts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ParsedTopic {
    /// The `{tenant}` level.
    pub tenant: TenantId,
    /// The `{device}` level.
    pub device: DeviceId,
    /// Which topic of the device it is.
    pub kind: TopicKind,
}

impl fmt::Display for ParsedTopic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{TOPIC_ROOT}/{}/devices/{}/{}",
            self.tenant,
            self.device,
            self.kind.suffix()
        )
    }
}

/// Parses a concrete topic name (no wildcards) of any tenant and device.
///
/// Every level is checked: a level with `/`, `+`, `#`, a space, an empty level or an extra
/// level makes the whole topic invalid.
pub fn parse_topic(topic: &str) -> Result<ParsedTopic, TopicError> {
    if topic.len() > MAX_TOPIC_BYTES {
        return Err(TopicError::TooLong);
    }
    let mut levels = topic.split('/');
    let head = [levels.next(), levels.next()];
    if head != [Some("starkpel"), Some("v1")] {
        return Err(TopicError::Prefix);
    }
    let (Some(tenant), Some("devices"), Some(device)) =
        (levels.next(), levels.next(), levels.next())
    else {
        return Err(TopicError::Prefix);
    };
    let tenant = TenantId::new(tenant).map_err(|_| TopicError::Tenant)?;
    let device = DeviceId::new(device).map_err(|_| TopicError::Device)?;
    // The longest suffix has three levels; one more is enough to detect an extra level.
    let rest: Vec<&str> = levels.take(4).collect();
    let kind = TopicKind::from_levels(&rest)?;
    Ok(ParsedTopic {
        tenant,
        device,
        kind,
    })
}

/// Topic names of one device: `starkpel/v1/{tenant}/devices/{device}/...`.
///
/// The identifiers are typed ([`TenantId`], [`DeviceId`]), so a topic built here can never
/// contain a wildcard or an extra level.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Topics {
    tenant: TenantId,
    device: DeviceId,
    prefix: String,
}

impl Topics {
    /// Topics of `device` in `tenant`.
    #[must_use]
    pub fn new(tenant: TenantId, device: DeviceId) -> Self {
        let prefix = format!("{TOPIC_ROOT}/{tenant}/devices/{device}");
        Self {
            tenant,
            device,
            prefix,
        }
    }

    /// The tenant.
    #[must_use]
    pub fn tenant(&self) -> &TenantId {
        &self.tenant
    }

    /// The device.
    #[must_use]
    pub fn device(&self) -> &DeviceId {
        &self.device
    }

    /// The prefix `P`, without a trailing slash.
    #[must_use]
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// The name of one topic of this device.
    #[must_use]
    pub fn topic(&self, kind: TopicKind) -> String {
        format!("{}/{}", self.prefix, kind.suffix())
    }

    /// `P/presence`
    #[must_use]
    pub fn presence(&self) -> String {
        self.topic(TopicKind::Presence)
    }

    /// `P/state/reported`
    #[must_use]
    pub fn state_reported(&self) -> String {
        self.topic(TopicKind::StateReported)
    }

    /// `P/state/desired`
    #[must_use]
    pub fn state_desired(&self) -> String {
        self.topic(TopicKind::StateDesired)
    }

    /// `P/telemetry/metrics`
    #[must_use]
    pub fn telemetry_metrics(&self) -> String {
        self.topic(TopicKind::TelemetryMetrics)
    }

    /// `P/telemetry/latency`
    #[must_use]
    pub fn telemetry_latency(&self) -> String {
        self.topic(TopicKind::TelemetryLatency)
    }

    /// `P/events`
    #[must_use]
    pub fn events(&self) -> String {
        self.topic(TopicKind::Events)
    }

    /// `P/cmd/req/{cmd_id}`
    #[must_use]
    pub fn command_request(&self, cmd_id: CanonicalUuid) -> String {
        self.topic(TopicKind::CommandRequest(cmd_id))
    }

    /// `P/cmd/res/{cmd_id}`
    #[must_use]
    pub fn command_response(&self, cmd_id: CanonicalUuid) -> String {
        self.topic(TopicKind::CommandResponse(cmd_id))
    }

    /// The two topic filters the table subscribes to after connecting: `P/state/desired` and
    /// `P/cmd/req/+`. They are also everything the ACL lets it subscribe to.
    #[must_use]
    pub fn device_subscriptions(&self) -> [String; 2] {
        [
            format!("{}/state/desired", self.prefix),
            format!("{}/cmd/req/+", self.prefix),
        ]
    }

    /// The topic filters the ACL lets the table publish to.
    #[must_use]
    pub fn device_publish_filters(&self) -> [String; 5] {
        [
            format!("{}/presence", self.prefix),
            format!("{}/state/reported", self.prefix),
            format!("{}/telemetry/#", self.prefix),
            format!("{}/events", self.prefix),
            format!("{}/cmd/res/+", self.prefix),
        ]
    }

    /// Parses a topic that must belong to this device.
    pub fn parse(&self, topic: &str) -> Result<TopicKind, TopicError> {
        let parsed = parse_topic(topic)?;
        if parsed.tenant != self.tenant || parsed.device != self.device {
            return Err(TopicError::Foreign);
        }
        Ok(parsed.kind)
    }

    /// Applies the receiver rules to a message that arrived at the table.
    ///
    /// Besides [`receive`], the topic must belong to this device and be one the cloud
    /// publishes (`state/desired` or `cmd/req/{cmd_id}`); anything else is discarded with
    /// [`DiscardReason::UnexpectedTopic`].
    pub fn receive(&self, topic: &str, payload: &[u8]) -> Result<Received, Rejection> {
        match self.parse(topic) {
            Ok(kind) if kind.direction() == Direction::CloudToDevice => receive(topic, payload),
            Ok(_) => Err(Rejection::discard(
                DiscardReason::UnexpectedTopic,
                "the table does not consume this topic",
            )),
            Err(TopicError::Foreign) => Err(Rejection::discard(
                DiscardReason::UnexpectedTopic,
                TopicError::Foreign.to_string(),
            )),
            Err(e) => Err(Rejection::discard(DiscardReason::Topic, e.to_string())),
        }
    }
}

/// Topic filters the ACL lets the control-plane bridge publish to.
pub const BRIDGE_PUBLISH_FILTERS: [&str; 2] = [
    "starkpel/v1/+/devices/+/state/desired",
    "starkpel/v1/+/devices/+/cmd/req/+",
];

/// Topic filters the ACL lets the control-plane bridge subscribe to.
pub const BRIDGE_SUBSCRIBE_FILTERS: [&str; 5] = [
    "starkpel/v1/+/devices/+/presence",
    "starkpel/v1/+/devices/+/state/reported",
    "starkpel/v1/+/devices/+/telemetry/#",
    "starkpel/v1/+/devices/+/events",
    "starkpel/v1/+/devices/+/cmd/res/+",
];

/// Whether an MQTT topic filter matches a concrete topic name (MQTT 3.1.1, section 4.7).
///
/// `+` matches exactly one level and `#`, only as the last level, matches that level's parent
/// and everything below it. A malformed filter, or a "topic" that contains a wildcard, never
/// matches. Topics that start with `$` are not matched by a filter that starts with a
/// wildcard.
#[must_use]
pub fn filter_matches(filter: &str, topic: &str) -> bool {
    if filter.is_empty() || topic.is_empty() || topic.contains(['+', '#']) {
        return false;
    }
    if topic.starts_with('$') && (filter.starts_with('+') || filter.starts_with('#')) {
        return false;
    }
    let mut topic_levels = topic.split('/');
    let mut filter_levels = filter.split('/').peekable();
    while let Some(level) = filter_levels.next() {
        let is_last = filter_levels.peek().is_none();
        match level {
            "#" => return is_last,
            "+" => {
                if topic_levels.next().is_none() {
                    return false;
                }
            }
            literal => {
                if literal.contains(['+', '#']) || topic_levels.next() != Some(literal) {
                    return false;
                }
            }
        }
    }
    topic_levels.next().is_none()
}

// ---------------------------------------------------------------------------------------------
// Presence
// ---------------------------------------------------------------------------------------------

str_enum! {
    /// Whether the table is connected.
    pub enum PresenceStatus {
        Online => "online",
        Offline => "offline",
    }
}

str_enum! {
    /// Why the presence has that status.
    pub enum PresenceReason {
        Connected => "connected",
        GracefulShutdown => "graceful_shutdown",
        ConnectionLost => "connection_lost",
    }
}

/// Data of `P/presence` (`presence.schema.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Presence {
    /// Online or offline.
    pub status: PresenceStatus,
    /// `connected` when online; one of the other two when offline.
    pub reason: PresenceReason,
    /// When the connection this message refers to was established.
    pub connected_at: Timestamp,
    /// Version of the device agent.
    pub agent_version: Semver,
}

impl Presence {
    /// The message the table publishes after the `SUBACK`.
    #[must_use]
    pub fn online(connected_at: Timestamp, agent_version: Semver) -> Self {
        Self {
            status: PresenceStatus::Online,
            reason: PresenceReason::Connected,
            connected_at,
            agent_version,
        }
    }

    /// The message the table publishes before an orderly `DISCONNECT`.
    #[must_use]
    pub fn graceful_shutdown(connected_at: Timestamp, agent_version: Semver) -> Self {
        Self {
            status: PresenceStatus::Offline,
            reason: PresenceReason::GracefulShutdown,
            connected_at,
            agent_version,
        }
    }

    /// The Last Will registered in the `CONNECT`, published by the broker if the link drops.
    #[must_use]
    pub fn last_will(connected_at: Timestamp, agent_version: Semver) -> Self {
        Self {
            status: PresenceStatus::Offline,
            reason: PresenceReason::ConnectionLost,
            connected_at,
            agent_version,
        }
    }

    /// Whether this `offline` is a late message of an older connection: its `connected_at` is
    /// earlier than that of the last `online` received, so it must not mark the table as
    /// disconnected. Always `false` for an `online`.
    #[must_use]
    pub fn is_stale_offline(&self, last_online_connected_at: &Timestamp) -> bool {
        self.status == PresenceStatus::Offline && self.connected_at < *last_online_connected_at
    }
}

impl Validate for Presence {
    fn validate(&self) -> Result<(), ContractError> {
        let online = self.status == PresenceStatus::Online;
        let connected = self.reason == PresenceReason::Connected;
        check::ensure(
            online == connected,
            "reason",
            "must be `connected` when online and another reason when offline",
        )
    }
}

// ---------------------------------------------------------------------------------------------
// Device shadow: desired
// ---------------------------------------------------------------------------------------------

/// `sim` member of both shadow documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowSim {
    /// Simulation quality level.
    pub quality: Quality,
}

/// `telemetry` member of both shadow documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowTelemetry {
    /// Period of `telemetry/metrics` and `telemetry/latency` in seconds, 1..=3600.
    pub period_s: u16,
}

fn check_period(path: &str, period_s: u16) -> Result<(), ContractError> {
    check::int_range(path, u64::from(period_s), 1, 3600)
}

impl Validate for ShadowTelemetry {
    fn validate(&self) -> Result<(), ContractError> {
        check_period("period_s", self.period_s)
    }
}

/// `software` member of the desired state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredSoftware {
    /// Release channel.
    pub channel: Channel,
    /// Version the table should run, if any. Changing it does not start an update: the
    /// `start_ota` command does.
    #[serde(deserialize_with = "nullable")]
    pub target_version: Option<Semver>,
}

/// A case version withdrawn after its clinical approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WithdrawnCase {
    /// Case identifier.
    pub case_id: CaseId,
    /// Withdrawn version.
    pub case_version: u32,
    /// When it was withdrawn.
    pub withdrawn_at: Timestamp,
}

impl Validate for WithdrawnCase {
    fn validate(&self) -> Result<(), ContractError> {
        check_case_version("case_version", self.case_version)
    }
}

/// Names of the members of the desired state defined by version 1.
pub const DESIRED_KNOWN_MEMBERS: [&str; 8] = [
    "version",
    "sim",
    "telemetry",
    "cases",
    "software",
    "tickets",
    "revoked_ticket_ids",
    "withdrawn_cases",
];

/// Largest number of top-level members of a desired state (known and unknown together).
pub const DESIRED_MAX_MEMBERS: usize = 32;

/// Data of `P/state/desired` (`shadow-desired.schema.json`): what the table must have.
///
/// Always a complete document. The top level is the only extension point: unknown members
/// are kept in [`ShadowDesired::extensions`] so the table can list them in
/// `reported.desired_ignored_fields`; nested objects are closed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShadowDesired {
    /// Increasing version chosen by the cloud, from 1.
    pub version: u64,
    /// Simulation settings.
    pub sim: ShadowSim,
    /// Telemetry settings.
    pub telemetry: ShadowTelemetry,
    /// Cases that must be available, at most one entry per `case_id`. A case that is not
    /// listed is removed from the table.
    pub cases: Vec<CaseRef>,
    /// Software channel and target version.
    pub software: DesiredSoftware,
    /// Rehearsal tickets issued for this table (the complete store).
    pub tickets: Vec<SignedEnvelope>,
    /// Revoked tickets. A revoked ticket never authorizes a session.
    pub revoked_ticket_ids: Vec<TicketId>,
    /// Withdrawn case versions. No session starts on them.
    pub withdrawn_cases: Vec<WithdrawnCase>,
    /// Unknown top-level members, by name.
    #[serde(flatten)]
    pub extensions: BTreeMap<String, serde_json::Value>,
}

impl ShadowDesired {
    /// Names of the unknown top-level members in ascending order, as they go in
    /// `reported.desired_ignored_fields`.
    #[must_use]
    pub fn ignored_fields(&self) -> Vec<String> {
        self.extensions.keys().cloned().collect()
    }

    /// Whether a ticket is in the revocation list.
    #[must_use]
    pub fn is_revoked(&self, ticket_id: &TicketId) -> bool {
        self.revoked_ticket_ids.contains(ticket_id)
    }

    /// Whether a case version is in the withdrawal list.
    #[must_use]
    pub fn is_withdrawn(&self, case_id: &CaseId, case_version: u32) -> bool {
        self.withdrawn_cases
            .iter()
            .any(|w| w.case_id == *case_id && w.case_version == case_version)
    }
}

impl Validate for ShadowDesired {
    fn validate(&self) -> Result<(), ContractError> {
        check::int_range("version", self.version, 1, crate::MAX_SAFE_INTEGER)?;
        check::nested("telemetry", &self.telemetry)?;
        check::max_items("cases", self.cases.len(), 64)?;
        check::each("cases", &self.cases)?;
        // Section 6.1 (not expressible in the schema): at most one entry per case.
        for (i, case) in self.cases.iter().enumerate() {
            if self.cases[..i].iter().any(|c| c.case_id == case.case_id) {
                return check::fail(&format!("cases[{i}].case_id"), "a case is listed twice");
            }
        }
        check::max_items("tickets", self.tickets.len(), 32)?;
        check::each("tickets", &self.tickets)?;
        check::max_items("revoked_ticket_ids", self.revoked_ticket_ids.len(), 1024)?;
        check::unique("revoked_ticket_ids", &self.revoked_ticket_ids)?;
        check::max_items("withdrawn_cases", self.withdrawn_cases.len(), 256)?;
        check::each("withdrawn_cases", &self.withdrawn_cases)?;
        if DESIRED_KNOWN_MEMBERS.len() + self.extensions.len() > DESIRED_MAX_MEMBERS {
            return check::fail(
                "",
                format!("at most {DESIRED_MAX_MEMBERS} top-level members"),
            );
        }
        for name in self.extensions.keys() {
            if !check::snake_name(name, 47) {
                return check::fail(name, "member names must match ^[a-z][a-z0-9_]{0,47}$");
            }
            if DESIRED_KNOWN_MEMBERS.contains(&name.as_str()) {
                return check::fail(name, "an extension cannot reuse the name of a known member");
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Device shadow: reported
// ---------------------------------------------------------------------------------------------

str_enum! {
    /// Why a newer desired state could not be applied.
    pub enum DesiredErrorCode {
        InvalidMessage => "invalid_message",
        ApplyFailed => "apply_failed",
    }
}

/// `reported.desired_error`: the last newer desired state that could not be applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredError {
    /// Version of that desired state, or 0 if it could not be read.
    pub version: u64,
    /// Why.
    pub code: DesiredErrorCode,
    /// Text for an operator, 1..=300 characters.
    pub message: String,
}

impl DesiredError {
    /// Builds the entry, clipping `message` to the length the contract allows.
    #[must_use]
    pub fn new(version: u64, code: DesiredErrorCode, message: &str) -> Self {
        let message = clip_message(message);
        let message = if message.is_empty() {
            code.as_str().to_owned()
        } else {
            message
        };
        Self {
            version,
            code,
            message,
        }
    }
}

impl Validate for DesiredError {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("version", self.version)?;
        check::str_len("message", &self.message, 1, MAX_MESSAGE_CHARS)
    }
}

str_enum! {
    /// Synchronization state of one desired case.
    pub enum SyncState {
        Pending => "pending",
        Downloading => "downloading",
        Verifying => "verifying",
        Synced => "synced",
        Failed => "failed",
        Removing => "removing",
    }
}

str_enum! {
    /// Why a case could not be synchronized (`specs/case-bundle.md`, section 6).
    pub enum CaseSyncError {
        DownloadFailed => "download_failed",
        HashMismatch => "hash_mismatch",
        SignatureInvalid => "signature_invalid",
        UnknownKey => "unknown_key",
        ManifestInvalid => "manifest_invalid",
        UnsupportedFormat => "unsupported_format",
        StorageFull => "storage_full",
    }
}

/// Synchronization state of one case (`shadow-reported#/$defs/case_sync`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseSync {
    /// Case identifier.
    pub case_id: CaseId,
    /// Case version.
    pub case_version: u32,
    /// SHA-256 of the manifest of that version.
    pub manifest_sha256: Sha256Hex,
    /// Where the synchronization is.
    pub sync_state: SyncState,
    /// Bytes downloaded so far.
    pub bytes_done: u64,
    /// Total bytes, once known.
    #[serde(deserialize_with = "nullable")]
    pub bytes_total: Option<u64>,
    /// Present exactly when `sync_state` is `failed`.
    #[serde(deserialize_with = "nullable")]
    pub error: Option<CaseSyncError>,
}

impl CaseSync {
    /// The case version this entry refers to.
    #[must_use]
    pub const fn case_ref(&self) -> CaseRef {
        CaseRef {
            case_id: self.case_id,
            case_version: self.case_version,
            manifest_sha256: self.manifest_sha256,
        }
    }
}

impl Validate for CaseSync {
    fn validate(&self) -> Result<(), ContractError> {
        check_case_version("case_version", self.case_version)?;
        check::u53("bytes_done", self.bytes_done)?;
        if let Some(total) = self.bytes_total {
            check::u53("bytes_total", total)?;
        }
        check::ensure(
            (self.sync_state == SyncState::Failed) == self.error.is_some(),
            "error",
            "must be present exactly when sync_state is `failed`",
        )
    }
}

str_enum! {
    /// Result of verifying one entry of `desired.tickets`.
    pub enum TicketVerdict {
        Accepted => "accepted",
        Rejected => "rejected",
    }
}

/// Verification result of one desired ticket (`shadow-reported#/$defs/ticket_status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TicketStatus {
    /// SHA-256 of the decoded payload bytes of the envelope (identifies the entry even when
    /// the ticket cannot be read).
    pub payload_sha256: Sha256Hex,
    /// Ticket identifier, when the payload could be read.
    #[serde(deserialize_with = "nullable")]
    pub ticket_id: Option<TicketId>,
    /// Accepted or rejected.
    pub status: TicketVerdict,
    /// Present exactly when rejected.
    #[serde(deserialize_with = "nullable")]
    pub error: Option<TicketError>,
    /// Whether the ticket is in the revocation list.
    pub revoked: bool,
}

impl Validate for TicketStatus {
    fn validate(&self) -> Result<(), ContractError> {
        match self.status {
            TicketVerdict::Accepted => {
                check::ensure(self.error.is_none(), "error", "must be null when accepted")?;
                check::ensure(
                    self.ticket_id.is_some(),
                    "ticket_id",
                    "must be present when accepted",
                )
            }
            TicketVerdict::Rejected => check::ensure(
                self.error.is_some(),
                "error",
                "must be present when rejected",
            ),
        }
    }
}

str_enum! {
    /// State of the software update (`specs/mqtt-topics.md`, section 10).
    pub enum OtaState {
        Idle => "idle",
        Downloading => "downloading",
        Verifying => "verifying",
        Staged => "staged",
        Applying => "applying",
        Confirming => "confirming",
        Failed => "failed",
        RolledBack => "rolled_back",
    }
}

impl OtaState {
    /// Whether the contract allows going from `self` to `next`.
    #[must_use]
    pub const fn can_transition_to(self, next: OtaState) -> bool {
        use OtaState as S;
        matches!(
            (self, next),
            (S::Idle | S::Failed | S::RolledBack, S::Downloading)
                | (S::Downloading, S::Verifying | S::Failed)
                | (S::Verifying, S::Staged | S::Failed)
                | (S::Staged, S::Applying)
                | (S::Applying, S::Confirming | S::RolledBack)
                | (S::Confirming, S::Idle | S::RolledBack)
        )
    }
}

/// `software` member of the reported state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportedSoftware {
    /// Release channel in force.
    pub channel: Channel,
    /// Version running.
    pub version: Semver,
    /// State of the update.
    pub ota_state: OtaState,
    /// Version being installed, if any.
    #[serde(deserialize_with = "nullable")]
    pub ota_target_version: Option<Semver>,
    /// Last update error, 1..=200 characters.
    #[serde(deserialize_with = "nullable")]
    pub ota_error: Option<String>,
}

impl Validate for ReportedSoftware {
    fn validate(&self) -> Result<(), ContractError> {
        check::opt_str_len("ota_error", &self.ota_error, 1, 200)
    }
}

/// `peripheral` member of the reported state: link with the peripheral node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportedPeripheral {
    /// Whether the link is up.
    pub connected: bool,
    /// Whether the stop input is asserted. Always `true` without a link (fail-safe).
    pub stop_asserted: bool,
    /// Firmware version `major.minor.patch`, once known.
    #[serde(deserialize_with = "nullable")]
    pub fw_version: Option<String>,
    /// Hardware revision, once known.
    #[serde(deserialize_with = "nullable")]
    pub hw_rev: Option<u8>,
    /// Serial number of the node, once known.
    #[serde(deserialize_with = "nullable")]
    pub device_serial: Option<u32>,
    /// The node restarted because of its watchdog.
    pub watchdog_reset: bool,
    /// The node stopped hearing from the host.
    pub host_timeout: bool,
}

fn is_firmware_version(text: &str) -> bool {
    let mut parts = 0;
    for part in text.split('.') {
        parts += 1;
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    parts == 3
}

impl Validate for ReportedPeripheral {
    fn validate(&self) -> Result<(), ContractError> {
        check::ensure(
            self.connected || self.stop_asserted,
            "stop_asserted",
            "must be true when the peripheral is not connected",
        )?;
        match &self.fw_version {
            Some(v) if !is_firmware_version(v) => check::fail(
                "fw_version",
                "must be three numbers of 1 to 3 digits joined by dots",
            ),
            _ => Ok(()),
        }
    }
}

/// `runtime` member of the reported state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportedRuntime {
    /// Coarse runtime state.
    pub state: RuntimeState,
    /// Runtime version.
    pub version: Semver,
    /// Session in progress, if any.
    #[serde(deserialize_with = "nullable")]
    pub session_id: Option<SessionId>,
    /// Case loaded, if any.
    #[serde(deserialize_with = "nullable")]
    pub active_case: Option<CaseRef>,
}

impl Validate for ReportedRuntime {
    fn validate(&self) -> Result<(), ContractError> {
        check::nested("active_case", &self.active_case)
    }
}

/// `storage` member of the reported state. Byte and message counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportedStorage {
    /// Size of the data volume.
    pub total_bytes: u64,
    /// Free space.
    pub free_bytes: u64,
    /// Space used by the case store.
    pub case_store_bytes: u64,
    /// Space used by the store-and-forward queue.
    pub queue_bytes: u64,
    /// Messages waiting in the queue.
    pub queue_messages: u64,
    /// Session logs not yet uploaded.
    pub pending_session_logs: u64,
}

impl Validate for ReportedStorage {
    fn validate(&self) -> Result<(), ContractError> {
        for (name, v) in [
            ("total_bytes", self.total_bytes),
            ("free_bytes", self.free_bytes),
            ("case_store_bytes", self.case_store_bytes),
            ("queue_bytes", self.queue_bytes),
            ("queue_messages", self.queue_messages),
            ("pending_session_logs", self.pending_session_logs),
        ] {
            check::u53(name, v)?;
        }
        Ok(())
    }
}

/// Data of `P/state/reported` (`shadow-reported.schema.json`): what the table has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowReported {
    /// Increasing version, kept across restarts, from 1.
    pub version: u64,
    /// Last desired version applied; 0 if none.
    pub desired_version_applied: u64,
    /// Unknown top-level members of the desired state that were ignored, ascending.
    pub desired_ignored_fields: Vec<String>,
    /// Last newer desired state that could not be applied.
    #[serde(deserialize_with = "nullable")]
    pub desired_error: Option<DesiredError>,
    /// Simulation settings in force.
    pub sim: ShadowSim,
    /// Telemetry settings in force.
    pub telemetry: ShadowTelemetry,
    /// Synchronization state per desired case.
    pub cases: Vec<CaseSync>,
    /// Verification result of each entry of `desired.tickets`, in the same order.
    pub tickets: Vec<TicketStatus>,
    /// Software and update state.
    pub software: ReportedSoftware,
    /// Link with the peripheral node.
    pub peripheral: ReportedPeripheral,
    /// Runtime state.
    pub runtime: ReportedRuntime,
    /// Storage.
    pub storage: ReportedStorage,
}

impl Validate for ShadowReported {
    fn validate(&self) -> Result<(), ContractError> {
        check::int_range("version", self.version, 1, crate::MAX_SAFE_INTEGER)?;
        check::u53("desired_version_applied", self.desired_version_applied)?;
        check::max_items(
            "desired_ignored_fields",
            self.desired_ignored_fields.len(),
            32,
        )?;
        check::unique("desired_ignored_fields", &self.desired_ignored_fields)?;
        for (i, name) in self.desired_ignored_fields.iter().enumerate() {
            if !check::snake_name(name, 47) {
                return check::fail(
                    &format!("desired_ignored_fields[{i}]"),
                    "must match ^[a-z][a-z0-9_]{0,47}$",
                );
            }
        }
        check::nested("desired_error", &self.desired_error)?;
        check::nested("telemetry", &self.telemetry)?;
        check::max_items("cases", self.cases.len(), 64)?;
        check::each("cases", &self.cases)?;
        check::max_items("tickets", self.tickets.len(), 32)?;
        check::each("tickets", &self.tickets)?;
        check::nested("software", &self.software)?;
        check::nested("peripheral", &self.peripheral)?;
        check::nested("runtime", &self.runtime)?;
        check::nested("storage", &self.storage)
    }
}

// ---------------------------------------------------------------------------------------------
// Telemetry
// ---------------------------------------------------------------------------------------------

/// Host health. A member is `None` when the host has no such sensor.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SystemMetrics {
    /// CPU load, 0..=1.
    #[serde(deserialize_with = "nullable")]
    pub cpu_load_ratio: Option<f64>,
    /// Memory in use.
    #[serde(deserialize_with = "nullable")]
    pub mem_used_bytes: Option<u64>,
    /// Memory installed.
    #[serde(deserialize_with = "nullable")]
    pub mem_total_bytes: Option<u64>,
    /// Temperature in degrees Celsius, -100..=200.
    #[serde(deserialize_with = "nullable")]
    pub temperature_c: Option<f64>,
}

impl Validate for SystemMetrics {
    fn validate(&self) -> Result<(), ContractError> {
        if let Some(v) = self.cpu_load_ratio {
            check::unit("cpu_load_ratio", v)?;
        }
        if let Some(v) = self.mem_used_bytes {
            check::u53("mem_used_bytes", v)?;
        }
        if let Some(v) = self.mem_total_bytes {
            check::u53("mem_total_bytes", v)?;
        }
        if let Some(v) = self.temperature_c {
            check::num_range("temperature_c", v, -100.0, 200.0)?;
        }
        Ok(())
    }
}

/// Runtime counters. Members ending in `_total` count since the boot named by `boot_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeMetrics {
    /// Coarse runtime state.
    pub state: RuntimeState,
    /// Simulation ticks.
    pub ticks_total: u64,
    /// Ticks that took longer than their period.
    pub tick_overruns_total: u64,
    /// Scene frames emitted.
    pub frames_emitted_total: u64,
    /// WebSocket clients connected now, 0..=1024.
    pub ws_clients: u16,
}

/// Hand-tracking counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackingMetrics {
    /// Hand frames received.
    pub hand_frames_total: u64,
    /// Times tracking was lost.
    pub tracking_losses_total: u64,
}

/// Peripheral-link counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeripheralMetrics {
    /// Whether the link is up.
    pub connected: bool,
    /// Frames accepted.
    pub frames_ok_total: u64,
    /// Frames rejected (CRC, framing, version).
    pub frames_rejected_total: u64,
    /// Times the link was lost.
    pub link_losses_total: u64,
}

/// Store-and-forward queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueMetrics {
    /// Messages waiting.
    pub pending_messages: u64,
    /// Bytes waiting.
    pub pending_bytes: u64,
    /// Telemetry messages dropped because the queue was full. Events are never dropped.
    pub dropped_total: u64,
}

/// MQTT connection counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MqttMetrics {
    /// Reconnections.
    pub reconnects_total: u64,
    /// Received messages discarded by the receiver rules.
    pub discarded_total: u64,
}

/// Data of `P/telemetry/metrics` (`telemetry-metrics.schema.json`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelemetryMetrics {
    /// Period in force, seconds, 1..=3600.
    pub period_s: u16,
    /// Seconds since the agent started.
    pub uptime_s: u64,
    /// Host health.
    pub system: SystemMetrics,
    /// Runtime counters.
    pub runtime: RuntimeMetrics,
    /// Tracking counters.
    pub tracking: TrackingMetrics,
    /// Peripheral-link counters.
    pub peripheral: PeripheralMetrics,
    /// Store-and-forward queue.
    pub queue: QueueMetrics,
    /// MQTT connection counters.
    pub mqtt: MqttMetrics,
}

impl Validate for TelemetryMetrics {
    fn validate(&self) -> Result<(), ContractError> {
        check_period("period_s", self.period_s)?;
        check::u53("uptime_s", self.uptime_s)?;
        check::nested("system", &self.system)?;
        check::int_range(
            "runtime.ws_clients",
            u64::from(self.runtime.ws_clients),
            0,
            1024,
        )?;
        for (name, v) in [
            ("runtime.ticks_total", self.runtime.ticks_total),
            (
                "runtime.tick_overruns_total",
                self.runtime.tick_overruns_total,
            ),
            (
                "runtime.frames_emitted_total",
                self.runtime.frames_emitted_total,
            ),
            (
                "tracking.hand_frames_total",
                self.tracking.hand_frames_total,
            ),
            (
                "tracking.tracking_losses_total",
                self.tracking.tracking_losses_total,
            ),
            (
                "peripheral.frames_ok_total",
                self.peripheral.frames_ok_total,
            ),
            (
                "peripheral.frames_rejected_total",
                self.peripheral.frames_rejected_total,
            ),
            (
                "peripheral.link_losses_total",
                self.peripheral.link_losses_total,
            ),
            ("queue.pending_messages", self.queue.pending_messages),
            ("queue.pending_bytes", self.queue.pending_bytes),
            ("queue.dropped_total", self.queue.dropped_total),
            ("mqtt.reconnects_total", self.mqtt.reconnects_total),
            ("mqtt.discarded_total", self.mqtt.discarded_total),
        ] {
            check::u53(name, v)?;
        }
        Ok(())
    }
}

/// Data of `P/telemetry/latency` (`telemetry-latency.schema.json`): per-stage summary over a
/// window. The values are measured by the runtime with its own clock; they include neither
/// the sensor nor the display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelemetryLatency {
    /// Start of the window.
    pub window_start: Timestamp,
    /// Length of the window in seconds, 1..=3600.
    pub window_s: u16,
    /// Session the window belongs to, if any.
    #[serde(deserialize_with = "nullable")]
    pub session_id: Option<SessionId>,
    /// One entry per stage that had samples (at most 7).
    pub stages: Vec<LatencyStageSummary>,
    /// Design targets the window is compared with.
    pub targets: LatencyTargets,
    /// Whether the runtime target was met; `None` without samples of that span.
    #[serde(deserialize_with = "nullable")]
    pub runtime_target_met: Option<bool>,
}

impl Validate for TelemetryLatency {
    fn validate(&self) -> Result<(), ContractError> {
        check::int_range("window_s", u64::from(self.window_s), 1, 3600)?;
        check::max_items("stages", self.stages.len(), 7)?;
        check::each("stages", &self.stages)?;
        check::nested("targets", &self.targets)
    }
}

// ---------------------------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------------------------

str_enum! {
    /// Alarm condition.
    pub enum AlarmCode {
        LatencyTargetExceeded => "latency_target_exceeded",
        TrackingLossSustained => "tracking_loss_sustained",
        PeripheralLost => "peripheral_lost",
        StopAsserted => "stop_asserted",
        SimUnstable => "sim_unstable",
        StorageLow => "storage_low",
        QueueOverflow => "queue_overflow",
        CaseVerificationFailed => "case_verification_failed",
        TicketRejected => "ticket_rejected",
        SessionDenied => "session_denied",
        OtaFailed => "ota_failed",
        ClockUnsynchronised => "clock_unsynchronised",
        IntegrityIncident => "integrity_incident",
        SelfTestFailed => "self_test_failed",
    }
}

impl AlarmCode {
    /// Whether the alarm describes a single occurrence, which is only ever emitted as
    /// `raised` (there is no condition that later clears).
    #[must_use]
    pub const fn is_single_occurrence(self) -> bool {
        matches!(
            self,
            AlarmCode::TicketRejected
                | AlarmCode::SessionDenied
                | AlarmCode::OtaFailed
                | AlarmCode::CaseVerificationFailed
                | AlarmCode::SelfTestFailed
                | AlarmCode::IntegrityIncident
        )
    }
}

/// Data of `P/events` (`device-event.schema.json`), discriminated by `event`.
///
/// Events identify the operator with an opaque `user_id`; they never say who observes. A
/// redelivered event carries the same `event_id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeviceEvent {
    /// `start_session` was applied.
    SessionStarted {
        /// Idempotency key of the event.
        event_id: CanonicalUuid,
        /// When it happened.
        occurred_at: Timestamp,
        /// The session.
        session_id: SessionId,
        /// The case version rehearsed.
        case: CaseRef,
        /// The ticket that authorized it, if one did.
        #[serde(deserialize_with = "nullable")]
        ticket_id: Option<TicketId>,
        /// Operator of the session (opaque identifier).
        operator: UserId,
    },
    /// The session log was closed.
    SessionEnded {
        /// Idempotency key of the event.
        event_id: CanonicalUuid,
        /// When it happened.
        occurred_at: Timestamp,
        /// The session.
        session_id: SessionId,
        /// Why it ended.
        reason: SessionEndReason,
        /// Duration in seconds, 0..=604800.
        duration_s: f64,
        /// Records in the session log (at least `session_start` and `session_end`).
        record_count: u64,
        /// SHA-256 of the last record, so the cloud can check the uploaded log.
        last_record_sha256: Sha256Hex,
    },
    /// An alarm condition started or ended.
    Alarm {
        /// Idempotency key of the event.
        event_id: CanonicalUuid,
        /// When it happened.
        occurred_at: Timestamp,
        /// Which condition.
        code: AlarmCode,
        /// How serious.
        severity: Severity,
        /// Raised or cleared.
        state: RaisedCleared,
        /// Text for an operator, 1..=300 characters.
        message: String,
        /// Session in progress, if any.
        #[serde(deserialize_with = "nullable")]
        session_id: Option<SessionId>,
    },
}

impl DeviceEvent {
    /// The value of the `event` member.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            DeviceEvent::SessionStarted { .. } => "session_started",
            DeviceEvent::SessionEnded { .. } => "session_ended",
            DeviceEvent::Alarm { .. } => "alarm",
        }
    }

    /// Idempotency key of the event.
    #[must_use]
    pub const fn event_id(&self) -> CanonicalUuid {
        match self {
            DeviceEvent::SessionStarted { event_id, .. }
            | DeviceEvent::SessionEnded { event_id, .. }
            | DeviceEvent::Alarm { event_id, .. } => *event_id,
        }
    }

    /// When the event happened.
    #[must_use]
    pub const fn occurred_at(&self) -> &Timestamp {
        match self {
            DeviceEvent::SessionStarted { occurred_at, .. }
            | DeviceEvent::SessionEnded { occurred_at, .. }
            | DeviceEvent::Alarm { occurred_at, .. } => occurred_at,
        }
    }
}

impl Validate for DeviceEvent {
    fn validate(&self) -> Result<(), ContractError> {
        match self {
            DeviceEvent::SessionStarted { case, .. } => check::nested("case", case),
            DeviceEvent::SessionEnded {
                duration_s,
                record_count,
                ..
            } => {
                check::num_range("duration_s", *duration_s, 0.0, 604_800.0)?;
                check::int_range("record_count", *record_count, 2, crate::MAX_SAFE_INTEGER)
            }
            DeviceEvent::Alarm {
                code,
                state,
                message,
                ..
            } => {
                check::str_len("message", message, 1, MAX_MESSAGE_CHARS)?;
                // Section 8 (not expressible in the schema as written).
                check::ensure(
                    !(code.is_single_occurrence() && *state == RaisedCleared::Cleared),
                    "state",
                    "a single-occurrence alarm is only emitted as `raised`",
                )
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------------------------

str_enum! {
    /// Name of a cloud-to-device command of version 1.
    pub enum DeviceCommandName {
        Ping => "ping",
        SyncCases => "sync_cases",
        RunSelfTest => "run_self_test",
        CollectDiagnostics => "collect_diagnostics",
        StartOta => "start_ota",
    }
}

impl DeviceCommandName {
    /// Looks a name up; `None` for a name version 1 does not define.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|n| n.as_str() == name)
    }
}

str_enum! {
    /// A check of `run_self_test`.
    pub enum SelfTest {
        Peripheral => "peripheral",
        Storage => "storage",
        CaseStore => "case_store",
        Clock => "clock",
        Runtime => "runtime",
    }
}

/// Smallest `max_bytes` of `collect_diagnostics`.
pub const DIAGNOSTICS_MIN_BYTES: u32 = 1024;
/// Largest `max_bytes` of `collect_diagnostics` (1 GiB).
pub const DIAGNOSTICS_MAX_BYTES: u32 = 1_073_741_824;

/// `name` and `params` of a command request, together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceCommand {
    /// Answered `succeeded` immediately.
    Ping,
    /// Re-evaluate the retained desired state; with `reverify`, check again the hashes and
    /// signature of the cases already synchronized.
    SyncCases {
        /// Verify again what is already synchronized.
        reverify: bool,
    },
    /// Run the listed checks (1 to 5, without repetition).
    RunSelfTest {
        /// Checks to run.
        tests: Vec<SelfTest>,
    },
    /// Build a diagnostics archive and upload it. Never includes session logs or case data.
    CollectDiagnostics {
        /// Include the agent and runtime logs.
        include_logs: bool,
        /// Size limit of the archive in bytes.
        max_bytes: u32,
    },
    /// Start a software update from a signed OTA manifest.
    StartOta {
        /// Signed envelope whose payload is an `ota-manifest`.
        manifest: SignedEnvelope,
    },
}

impl DeviceCommand {
    /// The `name` member.
    #[must_use]
    pub const fn name(&self) -> DeviceCommandName {
        match self {
            DeviceCommand::Ping => DeviceCommandName::Ping,
            DeviceCommand::SyncCases { .. } => DeviceCommandName::SyncCases,
            DeviceCommand::RunSelfTest { .. } => DeviceCommandName::RunSelfTest,
            DeviceCommand::CollectDiagnostics { .. } => DeviceCommandName::CollectDiagnostics,
            DeviceCommand::StartOta { .. } => DeviceCommandName::StartOta,
        }
    }
}

impl Validate for DeviceCommand {
    fn validate(&self) -> Result<(), ContractError> {
        match self {
            DeviceCommand::Ping | DeviceCommand::SyncCases { .. } => Ok(()),
            DeviceCommand::RunSelfTest { tests } => {
                check::min_items("tests", tests.len(), 1)?;
                check::max_items("tests", tests.len(), 5)?;
                check::unique("tests", tests)
            }
            DeviceCommand::CollectDiagnostics { max_bytes, .. } => check::int_range(
                "max_bytes",
                u64::from(*max_bytes),
                u64::from(DIAGNOSTICS_MIN_BYTES),
                u64::from(DIAGNOSTICS_MAX_BYTES),
            ),
            DeviceCommand::StartOta { manifest } => check::nested("manifest", manifest),
        }
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum ParamsOut<'a> {
    Ping {},
    SyncCases { reverify: bool },
    RunSelfTest { tests: &'a [SelfTest] },
    CollectDiagnostics { include_logs: bool, max_bytes: u32 },
    StartOta { manifest: &'a SignedEnvelope },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PingParams {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SyncCasesParams {
    reverify: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunSelfTestParams {
    tests: Vec<SelfTest>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CollectDiagnosticsParams {
    include_logs: bool,
    max_bytes: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartOtaParams {
    manifest: SignedEnvelope,
}

/// Data of `P/cmd/req/{cmd_id}` (`command-request.schema.json`).
///
/// Commands are idempotent by `cmd_id`: a redelivered request is not executed again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandRequest {
    /// Idempotency key; equal to the last topic level.
    pub cmd_id: CanonicalUuid,
    /// Name and parameters.
    pub command: DeviceCommand,
    /// When the cloud issued the command.
    pub issued_at: Timestamp,
    /// The table does not start executing the command at or after this instant.
    pub expires_at: Timestamp,
}

impl CommandRequest {
    /// Whether the command can no longer be started at `now` (`now >= expires_at`).
    #[must_use]
    pub fn is_expired_at(&self, now: &Timestamp) -> bool {
        *now >= self.expires_at
    }
}

impl Validate for CommandRequest {
    fn validate(&self) -> Result<(), ContractError> {
        check::nested("params", &self.command)?;
        // Section 3 of the MQTT contract: a check the schema does not express.
        check::ensure(
            self.expires_at > self.issued_at,
            "expires_at",
            "must be later than issued_at",
        )
    }
}

impl Serialize for CommandRequest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let params = match &self.command {
            DeviceCommand::Ping => ParamsOut::Ping {},
            DeviceCommand::SyncCases { reverify } => ParamsOut::SyncCases {
                reverify: *reverify,
            },
            DeviceCommand::RunSelfTest { tests } => ParamsOut::RunSelfTest { tests },
            DeviceCommand::CollectDiagnostics {
                include_logs,
                max_bytes,
            } => ParamsOut::CollectDiagnostics {
                include_logs: *include_logs,
                max_bytes: *max_bytes,
            },
            DeviceCommand::StartOta { manifest } => ParamsOut::StartOta { manifest },
        };
        let mut out = serializer.serialize_struct("CommandRequest", 5)?;
        out.serialize_field("cmd_id", &self.cmd_id)?;
        out.serialize_field("name", &self.command.name())?;
        out.serialize_field("params", &params)?;
        out.serialize_field("issued_at", &self.issued_at)?;
        out.serialize_field("expires_at", &self.expires_at)?;
        out.end()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandRequestIn {
    cmd_id: CanonicalUuid,
    name: DeviceCommandName,
    params: serde_json::Value,
    issued_at: Timestamp,
    expires_at: Timestamp,
}

impl<'de> Deserialize<'de> for CommandRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde_json::from_value;
        let raw = CommandRequestIn::deserialize(deserializer)?;
        let command = match raw.name {
            DeviceCommandName::Ping => {
                from_value::<PingParams>(raw.params).map(|PingParams {}| DeviceCommand::Ping)
            }
            DeviceCommandName::SyncCases => {
                from_value::<SyncCasesParams>(raw.params).map(|p| DeviceCommand::SyncCases {
                    reverify: p.reverify,
                })
            }
            DeviceCommandName::RunSelfTest => from_value::<RunSelfTestParams>(raw.params)
                .map(|p| DeviceCommand::RunSelfTest { tests: p.tests }),
            DeviceCommandName::CollectDiagnostics => {
                from_value::<CollectDiagnosticsParams>(raw.params).map(|p| {
                    DeviceCommand::CollectDiagnostics {
                        include_logs: p.include_logs,
                        max_bytes: p.max_bytes,
                    }
                })
            }
            DeviceCommandName::StartOta => {
                from_value::<StartOtaParams>(raw.params).map(|p| DeviceCommand::StartOta {
                    manifest: p.manifest,
                })
            }
        }
        .map_err(|e| serde::de::Error::custom(format!("params of `{}`: {e}", raw.name)))?;
        Ok(CommandRequest {
            cmd_id: raw.cmd_id,
            command,
            issued_at: raw.issued_at,
            expires_at: raw.expires_at,
        })
    }
}

str_enum! {
    /// Status of a command response.
    pub enum CommandResponseStatus {
        Accepted => "accepted",
        Rejected => "rejected",
        Succeeded => "succeeded",
        Failed => "failed",
        Expired => "expired",
    }
}

impl CommandResponseStatus {
    /// Whether no further response follows. Only `accepted` is not terminal.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        !matches!(self, CommandResponseStatus::Accepted)
    }
}

/// Values of `detail.code` defined by version 1 (`specs/mqtt-topics.md`, section 9.3).
///
/// The set is open: codes can be added without a new version, so `detail.code` is a string. A
/// receiver accepts any value that matches the pattern and treats unknown ones as a generic
/// error.
pub mod detail_code {
    /// The command did what it had to.
    pub const OK: &str = "ok";
    /// Received at or after `expires_at`.
    pub const EXPIRED: &str = "expired";
    /// `name` is not a command of this version.
    pub const UNKNOWN_COMMAND: &str = "unknown_command";
    /// The request does not validate.
    pub const INVALID_PARAMS: &str = "invalid_params";
    /// Another command of the same kind is running.
    pub const BUSY: &str = "busy";
    /// Not possible while a session is in progress.
    pub const SESSION_ACTIVE: &str = "session_active";
    /// The table clock is not synchronized, so expiry cannot be evaluated.
    pub const CLOCK_UNSYNCHRONISED: &str = "clock_unsynchronised";
    /// Signed document: the signature does not verify.
    pub const SIGNATURE_INVALID: &str = "signature_invalid";
    /// Signed document: the key is not in the trust store.
    pub const UNKNOWN_KEY: &str = "unknown_key";
    /// Signed document: the payload does not conform.
    pub const PAYLOAD_INVALID: &str = "payload_invalid";
    /// Signed document: format version not supported.
    pub const UNSUPPORTED_FORMAT: &str = "unsupported_format";
    /// OTA manifest for another target.
    pub const WRONG_TARGET: &str = "wrong_target";
    /// OTA manifest for another component.
    pub const WRONG_COMPONENT: &str = "wrong_component";
    /// OTA manifest older than the running version.
    pub const DOWNGRADE_NOT_ALLOWED: &str = "downgrade_not_allowed";
    /// The running version is older than the manifest requires.
    pub const VERSION_TOO_OLD: &str = "version_too_old";
    /// OTA manifest past its expiry.
    pub const MANIFEST_EXPIRED: &str = "manifest_expired";
    /// A download failed.
    pub const DOWNLOAD_FAILED: &str = "download_failed";
    /// A downloaded file does not have the expected size or hash.
    pub const HASH_MISMATCH: &str = "hash_mismatch";
    /// Not enough space.
    pub const STORAGE_FULL: &str = "storage_full";
    /// A self-test check failed.
    pub const SELF_TEST_FAILED: &str = "self_test_failed";
    /// The update was applied and reverted.
    pub const ROLLED_BACK: &str = "rolled_back";
    /// Unexpected error on the table.
    pub const INTERNAL_ERROR: &str = "internal_error";

    /// Every code of version 1, in the order of the specification.
    pub const ALL: [&str; 22] = [
        OK,
        EXPIRED,
        UNKNOWN_COMMAND,
        INVALID_PARAMS,
        BUSY,
        SESSION_ACTIVE,
        CLOCK_UNSYNCHRONISED,
        SIGNATURE_INVALID,
        UNKNOWN_KEY,
        PAYLOAD_INVALID,
        UNSUPPORTED_FORMAT,
        WRONG_TARGET,
        WRONG_COMPONENT,
        DOWNGRADE_NOT_ALLOWED,
        VERSION_TOO_OLD,
        MANIFEST_EXPIRED,
        DOWNLOAD_FAILED,
        HASH_MISMATCH,
        STORAGE_FULL,
        SELF_TEST_FAILED,
        ROLLED_BACK,
        INTERNAL_ERROR,
    ];
}

/// `detail` of a command response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandDetail {
    /// Machine-readable code, `^[a-z][a-z0-9_]{0,63}$` (see [`detail_code`]).
    pub code: String,
    /// Text for an operator, at most 300 characters (may be empty).
    pub message: String,
    /// Result of a command that finished well; an open object with at most 64 members.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub result: Option<serde_json::Map<String, serde_json::Value>>,
}

impl Validate for CommandDetail {
    fn validate(&self) -> Result<(), ContractError> {
        check::ensure(
            check::snake_name(&self.code, 63),
            "code",
            "must match ^[a-z][a-z0-9_]{0,63}$",
        )?;
        check::str_len("message", &self.message, 0, MAX_MESSAGE_CHARS)?;
        match &self.result {
            Some(result) => check::max_items("result", result.len(), 64),
            None => Ok(()),
        }
    }
}

/// Data of `P/cmd/res/{cmd_id}` (`command-response.schema.json`).
///
/// A command gets at most one `accepted` followed by exactly one terminal response.
/// Responses are correlated by `cmd_id`, not by the envelope (an update restarts the agent
/// and the response then carries a new `boot_id`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandResponse {
    /// The command answered.
    pub cmd_id: CanonicalUuid,
    /// Where the command is.
    pub status: CommandResponseStatus,
    /// Code, text and optional result.
    pub detail: CommandDetail,
    /// When the command finished; `None` exactly when `status` is `accepted`.
    #[serde(deserialize_with = "nullable")]
    pub finished_at: Option<Timestamp>,
}

impl CommandResponse {
    /// The non-terminal response: the command is going to run.
    #[must_use]
    pub fn accepted(cmd_id: CanonicalUuid) -> Self {
        Self {
            cmd_id,
            status: CommandResponseStatus::Accepted,
            detail: CommandDetail {
                code: detail_code::OK.to_owned(),
                message: String::new(),
                result: None,
            },
            finished_at: None,
        }
    }

    /// A terminal response. `message` is clipped to the length the contract allows; `code`
    /// is taken as given and checked by [`Validate`], which also refuses `accepted` here.
    #[must_use]
    pub fn terminal(
        cmd_id: CanonicalUuid,
        status: CommandResponseStatus,
        code: &str,
        message: &str,
        finished_at: Timestamp,
    ) -> Self {
        Self {
            cmd_id,
            status,
            detail: CommandDetail {
                code: code.to_owned(),
                message: clip_message(message),
                result: None,
            },
            finished_at: Some(finished_at),
        }
    }

    /// The `rejected` response for a request that [`receive`] refused with
    /// [`Rejection::CommandRejected`].
    #[must_use]
    pub fn rejected(
        cmd_id: CanonicalUuid,
        code: CommandRejectCode,
        message: &str,
        finished_at: Timestamp,
    ) -> Self {
        Self::terminal(
            cmd_id,
            CommandResponseStatus::Rejected,
            code.as_str(),
            message,
            finished_at,
        )
    }

    /// Adds `detail.result`.
    #[must_use]
    pub fn with_result(mut self, result: serde_json::Map<String, serde_json::Value>) -> Self {
        self.detail.result = Some(result);
        self
    }
}

impl Validate for CommandResponse {
    fn validate(&self) -> Result<(), ContractError> {
        check::nested("detail", &self.detail)?;
        check::ensure(
            self.status.is_terminal() == self.finished_at.is_some(),
            "finished_at",
            "must be null exactly when status is `accepted`",
        )
    }
}

/// Clips a text to [`MAX_MESSAGE_CHARS`] characters (not bytes), never splitting a character.
#[must_use]
pub fn clip_message(text: &str) -> String {
    text.chars().take(MAX_MESSAGE_CHARS).collect()
}

// ---------------------------------------------------------------------------------------------
// Envelope
// ---------------------------------------------------------------------------------------------

/// `schema` and `data` of an envelope, together.
#[derive(Debug, Clone, PartialEq)]
pub enum MqttBody {
    /// `presence/1`
    Presence(Presence),
    /// `shadow-desired/1`
    ShadowDesired(Box<ShadowDesired>),
    /// `shadow-reported/1`
    ShadowReported(Box<ShadowReported>),
    /// `telemetry-metrics/1`
    TelemetryMetrics(Box<TelemetryMetrics>),
    /// `telemetry-latency/1`
    TelemetryLatency(TelemetryLatency),
    /// `device-event/1`
    DeviceEvent(DeviceEvent),
    /// `command-request/1`
    CommandRequest(CommandRequest),
    /// `command-response/1`
    CommandResponse(CommandResponse),
}

impl MqttBody {
    /// The `schema` member that goes with this data.
    #[must_use]
    pub const fn schema(&self) -> SchemaId {
        match self {
            MqttBody::Presence(_) => SchemaId::Presence,
            MqttBody::ShadowDesired(_) => SchemaId::ShadowDesired,
            MqttBody::ShadowReported(_) => SchemaId::ShadowReported,
            MqttBody::TelemetryMetrics(_) => SchemaId::TelemetryMetrics,
            MqttBody::TelemetryLatency(_) => SchemaId::TelemetryLatency,
            MqttBody::DeviceEvent(_) => SchemaId::DeviceEvent,
            MqttBody::CommandRequest(_) => SchemaId::CommandRequest,
            MqttBody::CommandResponse(_) => SchemaId::CommandResponse,
        }
    }

    /// The topic of a device this data is published on.
    #[must_use]
    pub fn topic_kind(&self) -> TopicKind {
        match self {
            MqttBody::Presence(_) => TopicKind::Presence,
            MqttBody::ShadowDesired(_) => TopicKind::StateDesired,
            MqttBody::ShadowReported(_) => TopicKind::StateReported,
            MqttBody::TelemetryMetrics(_) => TopicKind::TelemetryMetrics,
            MqttBody::TelemetryLatency(_) => TopicKind::TelemetryLatency,
            MqttBody::DeviceEvent(_) => TopicKind::Events,
            MqttBody::CommandRequest(request) => TopicKind::CommandRequest(request.cmd_id),
            MqttBody::CommandResponse(response) => TopicKind::CommandResponse(response.cmd_id),
        }
    }

    fn from_data(schema: SchemaId, data: serde_json::Value) -> Result<Self, serde_json::Error> {
        use serde_json::from_value;
        Ok(match schema {
            SchemaId::Presence => MqttBody::Presence(from_value(data)?),
            SchemaId::ShadowDesired => MqttBody::ShadowDesired(from_value(data)?),
            SchemaId::ShadowReported => MqttBody::ShadowReported(from_value(data)?),
            SchemaId::TelemetryMetrics => MqttBody::TelemetryMetrics(from_value(data)?),
            SchemaId::TelemetryLatency => MqttBody::TelemetryLatency(from_value(data)?),
            SchemaId::DeviceEvent => MqttBody::DeviceEvent(from_value(data)?),
            SchemaId::CommandRequest => MqttBody::CommandRequest(from_value(data)?),
            SchemaId::CommandResponse => MqttBody::CommandResponse(from_value(data)?),
        })
    }
}

impl Validate for MqttBody {
    fn validate(&self) -> Result<(), ContractError> {
        match self {
            MqttBody::Presence(data) => data.validate(),
            MqttBody::ShadowDesired(data) => data.validate(),
            MqttBody::ShadowReported(data) => data.validate(),
            MqttBody::TelemetryMetrics(data) => data.validate(),
            MqttBody::TelemetryLatency(data) => data.validate(),
            MqttBody::DeviceEvent(data) => data.validate(),
            MqttBody::CommandRequest(data) => data.validate(),
            MqttBody::CommandResponse(data) => data.validate(),
        }
    }
}

/// A complete MQTT payload (`mqtt-envelope.schema.json`).
#[derive(Debug, Clone, PartialEq)]
pub struct MqttMessage {
    /// Tenant; equal to the `{tenant}` topic level.
    pub tenant_id: TenantId,
    /// Table the message comes from or goes to; equal to the `{device}` topic level.
    pub device_id: DeviceId,
    /// Random identifier of the current start of the publishing process.
    pub boot_id: CanonicalUuid,
    /// Counter of messages built by that process since it started, common to all topics.
    pub seq: u64,
    /// Wall-clock time at which the message was built (not when it was sent: a queued
    /// message keeps its creation time).
    pub ts: Timestamp,
    /// `schema` and `data`.
    pub body: MqttBody,
}

impl MqttMessage {
    /// The concrete topic this message is published on.
    #[must_use]
    pub fn topic(&self) -> String {
        ParsedTopic {
            tenant: self.tenant_id.clone(),
            device: self.device_id.clone(),
            kind: self.body.topic_kind(),
        }
        .to_string()
    }

    /// Serializes the message, refusing one that does not conform or that exceeds
    /// [`MAX_PAYLOAD_BYTES`] (the sender must not publish it).
    pub fn to_payload(&self) -> Result<Vec<u8>, EncodeError> {
        self.validate().map_err(EncodeError::Contract)?;
        let payload = serde_json::to_vec(self).map_err(|e| EncodeError::Json(e.to_string()))?;
        if payload.len() > MAX_PAYLOAD_BYTES {
            return Err(EncodeError::TooLarge {
                bytes: payload.len(),
            });
        }
        Ok(payload)
    }
}

/// Why a message cannot be published.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EncodeError {
    /// The message breaks a rule of its contract.
    #[error("message does not conform to its contract: {0}")]
    Contract(ContractError),
    /// A value cannot be written as JSON (a non-finite number in an open member).
    #[error("message cannot be written as JSON: {0}")]
    Json(String),
    /// The serialized message is larger than [`MAX_PAYLOAD_BYTES`].
    #[error("payload of {bytes} bytes exceeds the limit of 65536")]
    TooLarge {
        /// Size of the serialized message.
        bytes: usize,
    },
}

impl Validate for MqttMessage {
    fn validate(&self) -> Result<(), ContractError> {
        check::u53("seq", self.seq)?;
        check::nested("data", &self.body)
    }
}

impl Serialize for MqttMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("MqttMessage", 7)?;
        out.serialize_field("schema", &self.body.schema())?;
        out.serialize_field("tenant_id", &self.tenant_id)?;
        out.serialize_field("device_id", &self.device_id)?;
        out.serialize_field("boot_id", &self.boot_id)?;
        out.serialize_field("seq", &self.seq)?;
        out.serialize_field("ts", &self.ts)?;
        match &self.body {
            MqttBody::Presence(data) => out.serialize_field("data", data)?,
            MqttBody::ShadowDesired(data) => out.serialize_field("data", data)?,
            MqttBody::ShadowReported(data) => out.serialize_field("data", data)?,
            MqttBody::TelemetryMetrics(data) => out.serialize_field("data", data)?,
            MqttBody::TelemetryLatency(data) => out.serialize_field("data", data)?,
            MqttBody::DeviceEvent(data) => out.serialize_field("data", data)?,
            MqttBody::CommandRequest(data) => out.serialize_field("data", data)?,
            MqttBody::CommandResponse(data) => out.serialize_field("data", data)?,
        }
        out.end()
    }
}

/// The envelope with `data` still untyped.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEnvelope {
    schema: SchemaId,
    tenant_id: TenantId,
    device_id: DeviceId,
    boot_id: CanonicalUuid,
    seq: u64,
    ts: Timestamp,
    data: serde_json::Map<String, serde_json::Value>,
}

impl RawEnvelope {
    fn into_message(self) -> Result<MqttMessage, serde_json::Error> {
        let body = MqttBody::from_data(self.schema, serde_json::Value::Object(self.data))?;
        Ok(MqttMessage {
            tenant_id: self.tenant_id,
            device_id: self.device_id,
            boot_id: self.boot_id,
            seq: self.seq,
            ts: self.ts,
            body,
        })
    }
}

impl<'de> Deserialize<'de> for MqttMessage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawEnvelope::deserialize(deserializer)?;
        let schema = raw.schema;
        raw.into_message()
            .map_err(|e| serde::de::Error::custom(format!("data of `{schema}`: {e}")))
    }
}

// ---------------------------------------------------------------------------------------------
// Receiver rules
// ---------------------------------------------------------------------------------------------

str_enum! {
    /// Why a received message was discarded. These names are for logs and counters of this
    /// implementation; they are not values of a contract.
    pub enum DiscardReason {
        /// The topic is not one of the contract.
        Topic => "topic",
        /// A well-formed topic this receiver does not consume.
        UnexpectedTopic => "unexpected_topic",
        /// Larger than the maximum payload.
        PayloadTooLarge => "payload_too_large",
        /// Not strict JSON.
        InvalidJson => "invalid_json",
        /// The envelope members other than `data` do not validate.
        InvalidEnvelope => "invalid_envelope",
        /// `schema` is not the one of the topic (this includes unknown versions).
        UnexpectedSchema => "unexpected_schema",
        /// `tenant_id` or `device_id` differ from the topic.
        IdentityMismatch => "identity_mismatch",
        /// `data` does not validate.
        InvalidData => "invalid_data",
        /// `data.cmd_id` is unreadable or differs from the topic level.
        CommandIdMismatch => "command_id_mismatch",
    }
}

str_enum! {
    /// `detail.code` of the response to a command request that does not validate.
    pub enum CommandRejectCode {
        UnknownCommand => "unknown_command",
        InvalidParams => "invalid_params",
    }
}

/// What a receiver does with a payload that passed the rules.
#[derive(Debug, Clone, PartialEq)]
pub enum Received {
    /// A valid message for its topic.
    Message(Box<MqttMessage>),
    /// An empty payload on a retained topic: the MQTT way of deleting the retained message.
    /// It is ignored and is not counted as an error.
    RetainedDeletion,
}

/// What a receiver does with a payload that broke a rule.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Rejection {
    /// Discard the message and count it (`telemetry-metrics.mqtt.discarded_total`).
    #[error("message discarded ({reason}): {message}")]
    Discard {
        /// Which rule failed.
        reason: DiscardReason,
        /// Detail for the log.
        message: String,
    },
    /// A command request that does not validate but whose `cmd_id` is known: do not execute
    /// it and answer `rejected` with this code.
    #[error("command {cmd_id} rejected ({code}): {message}")]
    CommandRejected {
        /// The command to answer.
        cmd_id: CanonicalUuid,
        /// `unknown_command` or `invalid_params`.
        code: CommandRejectCode,
        /// Detail for `detail.message` (clip it with [`clip_message`]).
        message: String,
    },
    /// A desired state that does not validate: do not apply it, count it, and report it in
    /// `reported.desired_error` with code `invalid_message` (unless `version` is not newer
    /// than the last applied one and is not 0, in which case it is a stale duplicate).
    #[error("desired state {version} is invalid: {message}")]
    DesiredInvalid {
        /// `data.version` if it could be read, otherwise 0.
        version: u64,
        /// Detail for `desired_error.message`.
        message: String,
    },
}

impl Rejection {
    fn discard(reason: DiscardReason, message: impl Into<String>) -> Self {
        Rejection::Discard {
            reason,
            message: message.into(),
        }
    }

    /// Whether the message adds one to `telemetry-metrics.mqtt.discarded_total`.
    ///
    /// The contract says so for discarded messages and for an invalid desired state. It does
    /// not say it for a rejected command request, which is answered rather than discarded;
    /// this implementation does not count that case (assumption, documented in the README).
    #[must_use]
    pub const fn is_counted(&self) -> bool {
        !matches!(self, Rejection::CommandRejected { .. })
    }
}

fn data_member<'a>(document: &'a strict_json::Value, name: &str) -> Option<&'a strict_json::Value> {
    document.get("data").and_then(|data| data.get(name))
}

/// `data.version` of a desired state that could not be decoded; 0 when unreadable.
fn desired_version(document: &strict_json::Value) -> u64 {
    data_member(document, "version")
        .and_then(strict_json::Value::as_number)
        .and_then(strict_json::Number::as_u64_value)
        .filter(|v| *v <= crate::MAX_SAFE_INTEGER)
        .unwrap_or(0)
}

/// Applies the receiver rules of `specs/mqtt-topics.md` (section 3) to one publication.
///
/// In order:
///
/// 0. the topic is one of the contract, the payload is not larger than
///    [`MAX_PAYLOAD_BYTES`], and an empty payload on a retained topic is a deletion;
/// 1. the payload is strict JSON and an object;
/// 2. `schema` is the one of the topic (checked before decoding `data`, so an unknown
///    version is never interpreted);
/// 3. `tenant_id` and `device_id` equal the topic levels;
/// 4. the envelope and its `data` conform to the contract;
/// 5. on command topics, `data.cmd_id` equals the topic level.
///
/// A failure gives [`Rejection::Discard`], except the two cases the contract singles out:
/// [`Rejection::CommandRejected`] and [`Rejection::DesiredInvalid`].
///
/// The function does not look at retain flags, QoS or duplicates; idempotency (`version`,
/// `event_id`, `cmd_id`) and expiry are the caller's job. A table should call
/// [`Topics::receive`], which also checks that the topic is its own.
pub fn receive(topic: &str, payload: &[u8]) -> Result<Received, Rejection> {
    use DiscardReason as R;
    let parsed = parse_topic(topic).map_err(|e| Rejection::discard(R::Topic, e.to_string()))?;
    let kind = parsed.kind;
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(Rejection::discard(
            R::PayloadTooLarge,
            format!(
                "{} bytes exceed the limit of {MAX_PAYLOAD_BYTES}",
                payload.len()
            ),
        ));
    }
    if payload.is_empty() && kind.retained() {
        return Ok(Received::RetainedDeletion);
    }
    let is_desired = kind == TopicKind::StateDesired;
    // A desired state that cannot be decoded is reported, not just discarded.
    let invalid = |reason: R, version: u64, message: String| {
        if is_desired {
            Rejection::DesiredInvalid { version, message }
        } else {
            Rejection::discard(reason, message)
        }
    };

    let document =
        strict_json::parse(payload).map_err(|e| invalid(R::InvalidJson, 0, e.to_string()))?;
    if !document.is_object() {
        return Err(invalid(
            R::InvalidEnvelope,
            0,
            "the payload is not an object".to_owned(),
        ));
    }
    let version = if is_desired {
        desired_version(&document)
    } else {
        0
    };

    // Rule 2 first: a known or unknown schema that is not the one of the topic is discarded
    // without looking at anything else.
    match document.get("schema").map(strict_json::Value::as_str) {
        Some(Some(schema)) if schema == kind.schema().as_str() => {}
        Some(Some(_)) => {
            return Err(Rejection::discard(
                R::UnexpectedSchema,
                format!("`schema` is not `{}`", kind.schema()),
            ));
        }
        Some(None) | None => {
            return Err(invalid(
                R::InvalidEnvelope,
                version,
                "`schema` is missing or is not a string".to_owned(),
            ));
        }
    }
    // Rule 3, leniently: a message that names another tenant or device is discarded even if
    // the rest of it is malformed (defence in depth on top of the ACL).
    for (member, expected) in [
        ("tenant_id", parsed.tenant.as_str()),
        ("device_id", parsed.device.as_str()),
    ] {
        if let Some(Some(found)) = document.get(member).map(strict_json::Value::as_str) {
            if found != expected {
                return Err(Rejection::discard(
                    R::IdentityMismatch,
                    format!("`{member}` differs from the topic"),
                ));
            }
        }
    }

    // Typed decoding of the parsed document (numbers by value, as the schema reads them): the
    // envelope first, then `data` with the type its schema names. Both steps use the same
    // reading of the numbers, hence the closure.
    enum Failed {
        Envelope(String),
        Data(String),
    }
    let typed = strict_json::deserialize_value_with(&document, |reading| {
        let raw: RawEnvelope =
            serde_json::from_value(reading).map_err(|e| Failed::Envelope(e.to_string()))?;
        check::u53("seq", raw.seq).map_err(|e| Failed::Envelope(e.to_string()))?;
        raw.into_message().map_err(|e| Failed::Data(e.to_string()))
    })
    .map_err(|e| invalid(R::InvalidEnvelope, version, e.to_string()))?;
    let typed = match typed {
        Err(Failed::Envelope(message)) => {
            return Err(invalid(R::InvalidEnvelope, version, message));
        }
        Err(Failed::Data(message)) => Err(message),
        Ok(message) => Ok(message),
    };

    let message = match typed.and_then(|message| {
        // The JSON types of the whole document, envelope and `data`, against what the
        // typed message writes (see `strict_json::check_types`).
        strict_json::check_types(&document, &message).map_err(|e| e.to_string())?;
        message
            .body
            .validate()
            .map_err(|e| e.at("data").to_string())?;
        Ok(message)
    }) {
        Ok(message) => message,
        Err(message) => {
            return Err(match kind {
                TopicKind::CommandRequest(topic_id) => {
                    reject_command_request(&document, topic_id, message)
                }
                _ => invalid(R::InvalidData, version, message),
            });
        }
    };

    // Rule 4 of the contract: the command identifier of the data is the one of the topic.
    let data_cmd_id = match &message.body {
        MqttBody::CommandRequest(request) => Some(request.cmd_id),
        MqttBody::CommandResponse(response) => Some(response.cmd_id),
        _ => None,
    };
    if data_cmd_id != kind.cmd_id() {
        return Err(Rejection::discard(
            R::CommandIdMismatch,
            "`data.cmd_id` differs from the topic level",
        ));
    }
    Ok(Received::Message(Box::new(message)))
}

/// The exception for command requests: the envelope is valid and addressed to this topic,
/// but `data` does not validate.
fn reject_command_request(
    document: &strict_json::Value,
    topic_id: CanonicalUuid,
    message: String,
) -> Rejection {
    let cmd_id = data_member(document, "cmd_id")
        .and_then(strict_json::Value::as_str)
        .and_then(|text| CanonicalUuid::parse(text).ok());
    if cmd_id != Some(topic_id) {
        // Nobody to answer: there is no trustworthy command identifier.
        return Rejection::discard(
            DiscardReason::CommandIdMismatch,
            "`data.cmd_id` is unreadable or differs from the topic level",
        );
    }
    // A `name` that is a string but not a version 1 name is an unknown command; anything
    // else (missing members, parameters that do not validate, expiry not after issue) is
    // `invalid_params`.
    let code = match data_member(document, "name").and_then(strict_json::Value::as_str) {
        Some(name) if DeviceCommandName::from_name(name).is_none() => {
            CommandRejectCode::UnknownCommand
        }
        _ => CommandRejectCode::InvalidParams,
    };
    Rejection::CommandRejected {
        cmd_id: topic_id,
        code,
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CMD: &str = "0b9d2c3e-6f1a-4b7c-8d2e-3f4a5b6c7d8e";
    const OTHER_CMD: &str = "1c0e3d4f-7a2b-4c8d-9e3f-4a5b6c7d8e9f";

    fn topics() -> Topics {
        Topics::new(
            TenantId::new("tenant-a").unwrap(),
            DeviceId::new("table-01").unwrap(),
        )
    }

    fn cmd() -> CanonicalUuid {
        CanonicalUuid::parse(CMD).unwrap()
    }

    fn ts(text: &str) -> Timestamp {
        Timestamp::parse(text).unwrap()
    }

    fn envelope(schema: &str, data: serde_json::Value) -> serde_json::Value {
        json!({
            "schema": schema,
            "tenant_id": "tenant-a",
            "device_id": "table-01",
            "boot_id": "5a1c2e3f-0b4d-4c6e-8f7a-9b0c1d2e3f4a",
            "seq": 7,
            "ts": "2026-01-15T09:00:00Z",
            "data": data,
        })
    }

    fn desired_data() -> serde_json::Value {
        json!({
            "version": 12,
            "sim": {"quality": "medium"},
            "telemetry": {"period_s": 10},
            "cases": [],
            "software": {"channel": "stable", "target_version": null},
            "tickets": [],
            "revoked_ticket_ids": [],
            "withdrawn_cases": [],
        })
    }

    fn ping_data() -> serde_json::Value {
        json!({
            "cmd_id": CMD,
            "name": "ping",
            "params": {},
            "issued_at": "2026-01-15T09:00:00Z",
            "expires_at": "2026-01-15T09:05:00Z",
        })
    }

    fn bytes(value: &serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(value).unwrap()
    }

    fn discard_reason(result: Result<Received, Rejection>) -> DiscardReason {
        match result {
            Err(Rejection::Discard { reason, .. }) => reason,
            other => panic!("expected a discard, got {other:?}"),
        }
    }

    #[test]
    fn every_topic_round_trips_through_build_and_parse() {
        let topics = topics();
        let kinds = [
            TopicKind::Presence,
            TopicKind::StateReported,
            TopicKind::StateDesired,
            TopicKind::TelemetryMetrics,
            TopicKind::TelemetryLatency,
            TopicKind::Events,
            TopicKind::CommandRequest(cmd()),
            TopicKind::CommandResponse(cmd()),
        ];
        for kind in kinds {
            let name = topics.topic(kind);
            assert!(
                name.starts_with("starkpel/v1/tenant-a/devices/table-01/"),
                "{name}"
            );
            assert_eq!(topics.parse(&name), Ok(kind), "{name}");
            let parsed = parse_topic(&name).unwrap();
            assert_eq!(parsed.to_string(), name);
            assert_eq!(parsed.tenant.as_str(), "tenant-a");
            assert_eq!(parsed.device.as_str(), "table-01");
        }
        assert_eq!(
            topics.presence(),
            "starkpel/v1/tenant-a/devices/table-01/presence"
        );
        assert_eq!(
            topics.command_request(cmd()),
            format!("starkpel/v1/tenant-a/devices/table-01/cmd/req/{CMD}")
        );
        assert_eq!(
            topics.command_response(cmd()),
            format!("starkpel/v1/tenant-a/devices/table-01/cmd/res/{CMD}")
        );
        assert_eq!(
            topics.state_desired(),
            format!("{}/state/desired", topics.prefix())
        );
        assert_eq!(
            topics.state_reported(),
            format!("{}/state/reported", topics.prefix())
        );
        assert_eq!(
            topics.telemetry_metrics(),
            format!("{}/telemetry/metrics", topics.prefix())
        );
        assert_eq!(
            topics.telemetry_latency(),
            format!("{}/telemetry/latency", topics.prefix())
        );
        assert_eq!(topics.events(), format!("{}/events", topics.prefix()));
    }

    #[test]
    fn topic_table_matches_the_contract() {
        use Direction::{CloudToDevice, DeviceToCloud};
        let rows = [
            (TopicKind::Presence, DeviceToCloud, true, "presence/1"),
            (
                TopicKind::StateReported,
                DeviceToCloud,
                true,
                "shadow-reported/1",
            ),
            (
                TopicKind::StateDesired,
                CloudToDevice,
                true,
                "shadow-desired/1",
            ),
            (
                TopicKind::TelemetryMetrics,
                DeviceToCloud,
                false,
                "telemetry-metrics/1",
            ),
            (
                TopicKind::TelemetryLatency,
                DeviceToCloud,
                false,
                "telemetry-latency/1",
            ),
            (TopicKind::Events, DeviceToCloud, false, "device-event/1"),
            (
                TopicKind::CommandRequest(cmd()),
                CloudToDevice,
                false,
                "command-request/1",
            ),
            (
                TopicKind::CommandResponse(cmd()),
                DeviceToCloud,
                false,
                "command-response/1",
            ),
        ];
        for (kind, direction, retained, schema) in rows {
            assert_eq!(kind.direction(), direction, "{kind:?}");
            assert_eq!(kind.retained(), retained, "{kind:?}");
            assert_eq!(kind.schema().as_str(), schema, "{kind:?}");
        }
    }

    #[test]
    fn hostile_identifiers_cannot_become_topic_levels() {
        let hostile = [
            "",
            " ",
            "a b",
            "a/b",
            "/",
            "+",
            "#",
            "a+",
            "a#",
            "tenant/#",
            "..",
            "a.b",
            "$SYS",
            "-leading",
            "_leading",
            "tab\tinside",
            "line\n",
            "nul\0",
            "ñandú",
            "a\u{202e}b",
            &"a".repeat(65),
        ];
        for id in hostile {
            assert!(TenantId::new(id).is_err(), "tenant {id:?}");
            assert!(DeviceId::new(id).is_err(), "device {id:?}");
            // And the parser refuses the same text as a level.
            let as_tenant = format!("starkpel/v1/{id}/devices/table-01/presence");
            let as_device = format!("starkpel/v1/tenant-a/devices/{id}/presence");
            assert!(parse_topic(&as_tenant).is_err(), "{as_tenant:?}");
            assert!(parse_topic(&as_device).is_err(), "{as_device:?}");
        }
        // The longest identifiers are accepted and give the longest topic.
        let long = "a".repeat(64);
        let topics = Topics::new(TenantId::new(&long).unwrap(), DeviceId::new(&long).unwrap());
        let longest = topics.command_request(cmd());
        assert_eq!(longest.len(), MAX_TOPIC_BYTES);
        assert!(parse_topic(&longest).is_ok());
    }

    #[test]
    fn malformed_topics_are_rejected_with_a_specific_error() {
        let p = "starkpel/v1/tenant-a/devices/table-01";
        let cases = [
            ("", TopicError::Prefix),
            ("starkpel", TopicError::Prefix),
            (
                "starkpel/v2/tenant-a/devices/table-01/presence",
                TopicError::Prefix,
            ),
            (
                "Starkpel/v1/tenant-a/devices/table-01/presence",
                TopicError::Prefix,
            ),
            (
                "/starkpel/v1/tenant-a/devices/table-01/presence",
                TopicError::Prefix,
            ),
            (
                "starkpel/v1/tenant-a/device/table-01/presence",
                TopicError::Prefix,
            ),
            ("starkpel/v1/tenant-a/devices", TopicError::Prefix),
            ("starkpel/v1//devices/table-01/presence", TopicError::Tenant),
            ("starkpel/v1/tenant-a/devices//presence", TopicError::Device),
            (
                "starkpel/v1/+/devices/table-01/presence",
                TopicError::Tenant,
            ),
            ("starkpel/v1/tenant-a/devices/#", TopicError::Device),
        ];
        for (topic, expected) in cases {
            assert_eq!(parse_topic(topic), Err(expected), "{topic:?}");
        }
        let unknown = [
            p.to_owned(),
            format!("{p}/"),
            format!("{p}/presence/"),
            format!("{p}/presence/extra"),
            format!("{p}/state"),
            format!("{p}/state/other"),
            format!("{p}/telemetry/#"),
            format!("{p}/telemetry/metrics/extra"),
            format!("{p}/cmd/req"),
            format!("{p}/cmd/req/{CMD}/extra"),
            format!("{p}/cmd/other/{CMD}"),
            format!("{p}/PRESENCE"),
        ];
        for topic in &unknown {
            assert_eq!(parse_topic(topic), Err(TopicError::Unknown), "{topic:?}");
        }
        let bad_ids = [
            "+",
            "#",
            "",
            "not-a-uuid",
            &CMD.to_uppercase(),
            &format!("{{{CMD}}}"),
        ];
        for id in bad_ids {
            let topic = format!("{p}/cmd/req/{id}");
            assert_eq!(parse_topic(&topic), Err(TopicError::CommandId), "{topic:?}");
        }
        assert_eq!(
            parse_topic(&"a".repeat(MAX_TOPIC_BYTES + 1)),
            Err(TopicError::TooLong)
        );
        // A well-formed topic of somebody else.
        assert_eq!(
            topics().parse("starkpel/v1/tenant-b/devices/table-01/presence"),
            Err(TopicError::Foreign)
        );
        assert_eq!(
            topics().parse("starkpel/v1/tenant-a/devices/table-02/presence"),
            Err(TopicError::Foreign)
        );
    }

    #[test]
    fn filters_follow_the_acl_table() {
        let topics = topics();
        let other = Topics::new(
            TenantId::new("tenant-a").unwrap(),
            DeviceId::new("table-02").unwrap(),
        );
        let subscriptions = topics.device_subscriptions();
        let publish = topics.device_publish_filters();
        let matches =
            |filters: &[String], topic: &str| filters.iter().any(|f| filter_matches(f, topic));

        // What the table receives and what it may publish.
        assert!(matches(&subscriptions, &topics.state_desired()));
        assert!(matches(&subscriptions, &topics.command_request(cmd())));
        assert!(!matches(&subscriptions, &topics.command_response(cmd())));
        assert!(!matches(&subscriptions, &topics.state_reported()));
        for own in [
            topics.presence(),
            topics.state_reported(),
            topics.telemetry_metrics(),
            topics.telemetry_latency(),
            topics.events(),
            topics.command_response(cmd()),
        ] {
            assert!(matches(&publish, &own), "{own}");
            assert!(!matches(&subscriptions, &own), "{own}");
        }
        assert!(!matches(&publish, &topics.state_desired()));
        assert!(!matches(&publish, &topics.command_request(cmd())));
        // Nothing of another table.
        for foreign in [
            other.state_desired(),
            other.presence(),
            other.command_request(cmd()),
        ] {
            assert!(!matches(&subscriptions, &foreign), "{foreign}");
            assert!(!matches(&publish, &foreign), "{foreign}");
        }

        // The bridge is the counterpart, for every table.
        let bridge =
            |filters: &[&str], topic: &str| filters.iter().any(|f| filter_matches(f, topic));
        for t in [&topics, &other] {
            assert!(bridge(&BRIDGE_PUBLISH_FILTERS, &t.state_desired()));
            assert!(bridge(&BRIDGE_PUBLISH_FILTERS, &t.command_request(cmd())));
            assert!(!bridge(&BRIDGE_PUBLISH_FILTERS, &t.presence()));
            assert!(!bridge(&BRIDGE_PUBLISH_FILTERS, &t.command_response(cmd())));
            for consumed in [
                t.presence(),
                t.state_reported(),
                t.telemetry_metrics(),
                t.telemetry_latency(),
                t.events(),
                t.command_response(cmd()),
            ] {
                assert!(bridge(&BRIDGE_SUBSCRIBE_FILTERS, &consumed), "{consumed}");
            }
            assert!(!bridge(&BRIDGE_SUBSCRIBE_FILTERS, &t.state_desired()));
            assert!(!bridge(
                &BRIDGE_SUBSCRIBE_FILTERS,
                &t.command_request(cmd())
            ));
        }
    }

    #[test]
    fn filter_matching_follows_mqtt_wildcard_rules() {
        assert!(filter_matches("a/b", "a/b"));
        assert!(!filter_matches("a/b", "a/b/c"));
        assert!(!filter_matches("a/b/c", "a/b"));
        assert!(filter_matches("a/+", "a/b"));
        assert!(filter_matches("a/+", "a/"));
        assert!(!filter_matches("a/+", "a"));
        assert!(!filter_matches("a/+", "a/b/c"));
        assert!(filter_matches("a/#", "a"));
        assert!(filter_matches("a/#", "a/b/c"));
        assert!(filter_matches("#", "a/b"));
        assert!(filter_matches("+/+", "a/b"));
        // Malformed filters and wildcards in a topic name never match.
        assert!(!filter_matches("a/#/b", "a/x/b"));
        assert!(!filter_matches("a/b#", "a/b#"));
        assert!(!filter_matches("a/b+", "a/bc"));
        assert!(!filter_matches("a/+", "a/+"));
        assert!(!filter_matches("a/#", "a/#"));
        assert!(!filter_matches("", "a"));
        assert!(!filter_matches("a", ""));
        // Broker-internal topics are not reached through a leading wildcard.
        assert!(!filter_matches("#", "$SYS/broker"));
        assert!(!filter_matches("+/broker", "$SYS/broker"));
        assert!(filter_matches("$SYS/#", "$SYS/broker"));
    }

    #[test]
    fn envelope_round_trips_and_keeps_member_order() {
        let value = envelope("command-request/1", ping_data());
        let message: MqttMessage = serde_json::from_value(value.clone()).unwrap();
        message.validate().unwrap();
        assert_eq!(message.seq, 7);
        assert_eq!(message.body.schema(), SchemaId::CommandRequest);
        assert_eq!(message.topic(), topics().command_request(cmd()));
        let text = serde_json::to_string(&message).unwrap();
        assert!(
            text.starts_with(r#"{"schema":"command-request/1","tenant_id":"tenant-a","#),
            "{text}"
        );
        let back: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(back, value);
        assert_eq!(message.to_payload().unwrap(), text.into_bytes());

        // The envelope is closed and `data` must go with `schema`.
        let mut extra = value.clone();
        extra["extra"] = json!(1);
        assert!(serde_json::from_value::<MqttMessage>(extra).is_err());
        let mut wrong = value.clone();
        wrong["schema"] = json!("presence/1");
        assert!(serde_json::from_value::<MqttMessage>(wrong).is_err());
        let mut future = value;
        future["schema"] = json!("command-request/2");
        assert!(serde_json::from_value::<MqttMessage>(future).is_err());
    }

    #[test]
    fn oversized_or_nonconforming_messages_are_not_published() {
        let mut data = desired_data();
        data["notes"] = json!("x".repeat(MAX_PAYLOAD_BYTES));
        let message: MqttMessage =
            serde_json::from_value(envelope("shadow-desired/1", data)).unwrap();
        assert!(
            matches!(message.to_payload(), Err(EncodeError::TooLarge { bytes }) if bytes > MAX_PAYLOAD_BYTES)
        );

        // The limit is inclusive: a payload of exactly 65536 bytes is published and received,
        // and one byte more is neither.
        let sized = |extra: usize| -> MqttMessage {
            let mut data = desired_data();
            data["notes"] = json!("");
            let empty = bytes(&envelope("shadow-desired/1", data.clone())).len();
            data["notes"] = json!("x".repeat(MAX_PAYLOAD_BYTES - empty + extra));
            serde_json::from_value(envelope("shadow-desired/1", data)).unwrap()
        };
        let payload = sized(0).to_payload().unwrap();
        assert_eq!(payload.len(), MAX_PAYLOAD_BYTES);
        let topics = topics();
        assert!(matches!(
            topics.receive(&topics.state_desired(), &payload),
            Ok(Received::Message(_))
        ));
        assert_eq!(
            sized(1).to_payload(),
            Err(EncodeError::TooLarge {
                bytes: MAX_PAYLOAD_BYTES + 1
            })
        );
        let mut one_more = payload;
        one_more.push(b' ');
        assert!(matches!(
            topics.receive(&topics.state_desired(), &one_more),
            Err(Rejection::Discard {
                reason: DiscardReason::PayloadTooLarge,
                ..
            })
        ));

        let mut message: MqttMessage =
            serde_json::from_value(envelope("command-request/1", ping_data())).unwrap();
        message.seq = crate::MAX_SAFE_INTEGER + 1;
        assert!(matches!(message.to_payload(), Err(EncodeError::Contract(e)) if e.path == "seq"));
    }

    #[test]
    fn valid_messages_pass_the_receiver_rules() {
        let topics = topics();
        let desired = bytes(&envelope("shadow-desired/1", desired_data()));
        match topics.receive(&topics.state_desired(), &desired) {
            Ok(Received::Message(message)) => match message.body {
                MqttBody::ShadowDesired(data) => assert_eq!(data.version, 12),
                other => panic!("unexpected body {other:?}"),
            },
            other => panic!("unexpected {other:?}"),
        }
        let request = bytes(&envelope("command-request/1", ping_data()));
        match topics.receive(&topics.command_request(cmd()), &request) {
            Ok(Received::Message(message)) => match message.body {
                MqttBody::CommandRequest(data) => {
                    assert_eq!(data.command, DeviceCommand::Ping);
                    assert_eq!(data.cmd_id, cmd());
                }
                other => panic!("unexpected body {other:?}"),
            },
            other => panic!("unexpected {other:?}"),
        }
        // The cloud side uses the generic function for what the table publishes.
        let presence = envelope(
            "presence/1",
            json!({"status": "online", "reason": "connected",
                   "connected_at": "2026-01-15T09:00:00Z", "agent_version": "0.1.0"}),
        );
        assert!(matches!(
            receive(&topics.presence(), &bytes(&presence)),
            Ok(Received::Message(_))
        ));
        // The table itself does not consume its own publications.
        assert_eq!(
            discard_reason(topics.receive(&topics.presence(), &bytes(&presence))),
            DiscardReason::UnexpectedTopic
        );
    }

    #[test]
    fn empty_payload_deletes_a_retained_message_and_is_not_an_error() {
        let topics = topics();
        assert_eq!(
            topics.receive(&topics.state_desired(), b""),
            Ok(Received::RetainedDeletion)
        );
        assert_eq!(
            receive(&topics.presence(), b""),
            Ok(Received::RetainedDeletion)
        );
        assert_eq!(
            receive(&topics.state_reported(), b""),
            Ok(Received::RetainedDeletion)
        );
        // Commands and telemetry are never retained: an empty payload there is just invalid.
        assert_eq!(
            discard_reason(topics.receive(&topics.command_request(cmd()), b"")),
            DiscardReason::InvalidJson
        );
        assert_eq!(
            discard_reason(receive(&topics.events(), b"")),
            DiscardReason::InvalidJson
        );
    }

    #[test]
    fn discards_follow_the_rule_order() {
        let topics = topics();
        let req_topic = topics.command_request(cmd());
        let good = envelope("command-request/1", ping_data());

        // Topic problems.
        assert_eq!(
            discard_reason(topics.receive("starkpel/v1/x", b"{}")),
            DiscardReason::Topic
        );
        assert_eq!(
            discard_reason(topics.receive(
                "starkpel/v1/tenant-b/devices/table-01/state/desired",
                &bytes(&envelope("shadow-desired/1", desired_data()))
            )),
            DiscardReason::UnexpectedTopic
        );
        // Size before anything else about the payload.
        let huge = vec![b' '; MAX_PAYLOAD_BYTES + 1];
        assert_eq!(
            discard_reason(topics.receive(&req_topic, &huge)),
            DiscardReason::PayloadTooLarge
        );
        // Strict JSON: duplicate keys, a BOM, NaN.
        for bad in [
            &br#"{"schema":"command-request/1","schema":"command-request/1"}"#[..],
            b"\xEF\xBB\xBF{}",
            br#"{"seq": NaN}"#,
            b"not json",
        ] {
            assert_eq!(
                discard_reason(topics.receive(&req_topic, bad)),
                DiscardReason::InvalidJson
            );
        }
        assert_eq!(
            discard_reason(topics.receive(&req_topic, b"[]")),
            DiscardReason::InvalidEnvelope
        );
        // Rule 2: schema of another topic, and an unknown major version, are not interpreted.
        let mut wrong = good.clone();
        wrong["schema"] = json!("shadow-desired/1");
        assert_eq!(
            discard_reason(topics.receive(&req_topic, &bytes(&wrong))),
            DiscardReason::UnexpectedSchema
        );
        let mut future = good.clone();
        future["schema"] = json!("command-request/2");
        assert_eq!(
            discard_reason(topics.receive(&req_topic, &bytes(&future))),
            DiscardReason::UnexpectedSchema
        );
        // Rule 3.
        for member in ["tenant_id", "device_id"] {
            let mut other = good.clone();
            other[member] = json!("someone-else");
            assert_eq!(
                discard_reason(topics.receive(&req_topic, &bytes(&other))),
                DiscardReason::IdentityMismatch,
                "{member}"
            );
        }
        // Envelope members other than `data`.
        let mut no_boot = good.clone();
        no_boot.as_object_mut().unwrap().remove("boot_id");
        assert_eq!(
            discard_reason(topics.receive(&req_topic, &bytes(&no_boot))),
            DiscardReason::InvalidEnvelope
        );
        let mut offset = good.clone();
        offset["ts"] = json!("2026-01-15T10:00:00+01:00");
        assert_eq!(
            discard_reason(topics.receive(&req_topic, &bytes(&offset))),
            DiscardReason::InvalidEnvelope
        );
        let mut big_seq = good.clone();
        big_seq["seq"] = json!(9_007_199_254_740_992u64);
        assert_eq!(
            discard_reason(topics.receive(&req_topic, &bytes(&big_seq))),
            DiscardReason::InvalidEnvelope
        );
        let mut extra = good.clone();
        extra["extra"] = json!(true);
        assert_eq!(
            discard_reason(topics.receive(&req_topic, &bytes(&extra))),
            DiscardReason::InvalidEnvelope
        );
        // Rule 4: a valid request published on the topic of another command.
        let other_topic = topics.command_request(CanonicalUuid::parse(OTHER_CMD).unwrap());
        assert_eq!(
            discard_reason(topics.receive(&other_topic, &bytes(&good))),
            DiscardReason::CommandIdMismatch
        );
        // Invalid data on a topic without exception.
        let bad_presence = envelope("presence/1", json!({"status": "online"}));
        assert_eq!(
            discard_reason(receive(&topics.presence(), &bytes(&bad_presence))),
            DiscardReason::InvalidData
        );
        let wrong_reason = envelope(
            "presence/1",
            json!({"status": "online", "reason": "connection_lost",
                   "connected_at": "2026-01-15T09:00:00Z", "agent_version": "0.1.0"}),
        );
        assert_eq!(
            discard_reason(receive(&topics.presence(), &bytes(&wrong_reason))),
            DiscardReason::InvalidData
        );
        // A response whose cmd_id differs from the topic.
        let response = envelope(
            "command-response/1",
            json!({"cmd_id": OTHER_CMD, "status": "accepted",
                   "detail": {"code": "ok", "message": ""}, "finished_at": null}),
        );
        assert_eq!(
            discard_reason(receive(&topics.command_response(cmd()), &bytes(&response))),
            DiscardReason::CommandIdMismatch
        );
    }

    #[test]
    fn invalid_command_requests_are_answered_not_discarded() {
        let topics = topics();
        let req_topic = topics.command_request(cmd());
        let rejected = |data: serde_json::Value| match topics
            .receive(&req_topic, &bytes(&envelope("command-request/1", data)))
        {
            Err(Rejection::CommandRejected {
                cmd_id,
                code,
                message,
            }) => {
                assert_eq!(cmd_id, cmd());
                assert!(!message.is_empty());
                code
            }
            other => panic!("expected a rejected command, got {other:?}"),
        };
        // Unknown name.
        let mut data = ping_data();
        data["name"] = json!("reboot");
        assert_eq!(rejected(data), CommandRejectCode::UnknownCommand);
        // Parameters that do not validate.
        let mut data = ping_data();
        data["params"] = json!({"unexpected": 1});
        assert_eq!(rejected(data), CommandRejectCode::InvalidParams);
        let mut data = ping_data();
        data["name"] = json!("run_self_test");
        data["params"] = json!({"tests": []});
        assert_eq!(rejected(data), CommandRejectCode::InvalidParams);
        let mut data = ping_data();
        data["name"] = json!("collect_diagnostics");
        data["params"] = json!({"include_logs": true, "max_bytes": 10});
        assert_eq!(rejected(data), CommandRejectCode::InvalidParams);
        // Missing members.
        let mut data = ping_data();
        data.as_object_mut().unwrap().remove("expires_at");
        assert_eq!(rejected(data), CommandRejectCode::InvalidParams);
        let mut data = ping_data();
        data.as_object_mut().unwrap().remove("name");
        assert_eq!(rejected(data), CommandRejectCode::InvalidParams);
        // Expiry not after issue: a rule the schema does not express.
        let mut data = ping_data();
        data["expires_at"] = data["issued_at"].clone();
        assert_eq!(rejected(data), CommandRejectCode::InvalidParams);

        // Without a trustworthy cmd_id there is nobody to answer.
        for cmd_id in [
            json!(OTHER_CMD),
            json!(CMD.to_uppercase()),
            json!(17),
            json!(null),
        ] {
            let mut data = ping_data();
            data["name"] = json!("reboot");
            data["cmd_id"] = cmd_id;
            let result = topics.receive(&req_topic, &bytes(&envelope("command-request/1", data)));
            assert_eq!(discard_reason(result), DiscardReason::CommandIdMismatch);
        }
        let mut data = ping_data();
        data.as_object_mut().unwrap().remove("cmd_id");
        let result = topics.receive(&req_topic, &bytes(&envelope("command-request/1", data)));
        assert_eq!(discard_reason(result), DiscardReason::CommandIdMismatch);

        // The response a table builds from the rejection conforms to the contract.
        let response = CommandResponse::rejected(
            cmd(),
            CommandRejectCode::UnknownCommand,
            &"long ".repeat(200),
            ts("2026-01-15T09:00:01Z"),
        );
        response.validate().unwrap();
        assert_eq!(response.detail.code, detail_code::UNKNOWN_COMMAND);
        assert_eq!(response.detail.message.chars().count(), MAX_MESSAGE_CHARS);
        assert!(!Rejection::CommandRejected {
            cmd_id: cmd(),
            code: CommandRejectCode::InvalidParams,
            message: String::new()
        }
        .is_counted());
    }

    #[test]
    fn invalid_desired_state_is_reported_with_its_version() {
        let topics = topics();
        let topic = topics.state_desired();
        let invalid = |payload: &[u8]| match topics.receive(&topic, payload) {
            Err(rejection @ Rejection::DesiredInvalid { .. }) => {
                assert!(rejection.is_counted());
                match rejection {
                    Rejection::DesiredInvalid { version, message } => {
                        assert!(!message.is_empty());
                        version
                    }
                    _ => unreachable!(),
                }
            }
            other => panic!("expected an invalid desired state, got {other:?}"),
        };
        // Data that does not validate: the version is still read.
        let mut data = desired_data();
        data["sim"] = json!({"quality": "ultra"});
        assert_eq!(invalid(&bytes(&envelope("shadow-desired/1", data))), 12);
        let mut data = desired_data();
        data["sim"]["extra"] = json!(1);
        assert_eq!(invalid(&bytes(&envelope("shadow-desired/1", data))), 12);
        let mut data = desired_data();
        data.as_object_mut().unwrap().remove("withdrawn_cases");
        assert_eq!(invalid(&bytes(&envelope("shadow-desired/1", data))), 12);
        let mut data = desired_data();
        data["Upper"] = json!(1);
        assert_eq!(invalid(&bytes(&envelope("shadow-desired/1", data))), 12);
        // An unreadable version is reported as 0.
        let mut data = desired_data();
        data["version"] = json!("twelve");
        assert_eq!(invalid(&bytes(&envelope("shadow-desired/1", data))), 0);
        let mut data = desired_data();
        data["version"] = json!(0);
        assert_eq!(invalid(&bytes(&envelope("shadow-desired/1", data))), 0);
        // A broken envelope or payload on this topic is also reported.
        let mut broken = envelope("shadow-desired/1", desired_data());
        broken.as_object_mut().unwrap().remove("ts");
        assert_eq!(invalid(&bytes(&broken)), 12);
        assert_eq!(invalid(b"{not json"), 0);
        assert_eq!(invalid(b"[1, 2]"), 0);
        // But a message of another schema version or for another table is only discarded.
        let future = envelope("shadow-desired/2", desired_data());
        assert_eq!(
            discard_reason(topics.receive(&topic, &bytes(&future))),
            DiscardReason::UnexpectedSchema
        );
        let mut foreign = envelope("shadow-desired/1", json!({"version": 3}));
        foreign["device_id"] = json!("table-99");
        assert_eq!(
            discard_reason(topics.receive(&topic, &bytes(&foreign))),
            DiscardReason::IdentityMismatch
        );

        let error = DesiredError::new(12, DesiredErrorCode::InvalidMessage, &"é".repeat(400));
        error.validate().unwrap();
        assert_eq!(error.message.chars().count(), MAX_MESSAGE_CHARS);
        let error = DesiredError::new(0, DesiredErrorCode::InvalidMessage, "");
        error.validate().unwrap();
    }

    #[test]
    fn desired_state_keeps_unknown_top_level_members() {
        let mut data = desired_data();
        data["zeta_feature"] = json!({"enabled": true});
        data["alpha_feature"] = json!(3);
        let desired: ShadowDesired = serde_json::from_value(data.clone()).unwrap();
        desired.validate().unwrap();
        assert_eq!(desired.ignored_fields(), ["alpha_feature", "zeta_feature"]);
        let text = serde_json::to_string(&desired).unwrap();
        let back: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(back, data);

        // Names must follow the pattern and the total is bounded.
        let mut bad = desired.clone();
        bad.extensions.insert("Upper".to_owned(), json!(1));
        assert!(bad.validate().is_err());
        let mut clash = desired.clone();
        clash.extensions.insert("version".to_owned(), json!(1));
        assert!(clash.validate().is_err());
        let mut many = desired.clone();
        many.extensions.clear();
        for i in 0..24 {
            many.extensions.insert(format!("ext_{i:02}"), json!(i));
        }
        many.validate().unwrap();
        many.extensions.insert("one_more".to_owned(), json!(0));
        assert!(many.validate().is_err());

        // Nested objects are closed.
        let mut nested = desired_data();
        nested["telemetry"]["extra"] = json!(1);
        assert!(serde_json::from_value::<ShadowDesired>(nested).is_err());
    }

    #[test]
    fn desired_state_lists_are_checked() {
        let case = |id: &str, version: u32| json!({"case_id": id, "case_version": version, "manifest_sha256": "ab".repeat(32)});
        let id_a = "11111111-2222-4333-8444-555555555555";
        let id_b = "66666666-7777-4888-9999-aaaaaaaaaaaa";
        let mut data = desired_data();
        data["cases"] = json!([case(id_a, 1), case(id_b, 2)]);
        data["revoked_ticket_ids"] = json!([id_a]);
        data["withdrawn_cases"] =
            json!([{"case_id": id_a, "case_version": 3, "withdrawn_at": "2026-01-10T00:00:00Z"}]);
        let desired: ShadowDesired = serde_json::from_value(data.clone()).unwrap();
        desired.validate().unwrap();
        assert!(desired.is_revoked(&TicketId::parse(id_a).unwrap()));
        assert!(!desired.is_revoked(&TicketId::parse(id_b).unwrap()));
        assert!(desired.is_withdrawn(&CaseId::parse(id_a).unwrap(), 3));
        assert!(!desired.is_withdrawn(&CaseId::parse(id_a).unwrap(), 1));

        let mut twice = data.clone();
        twice["cases"] = json!([case(id_a, 1), case(id_a, 2)]);
        let twice: ShadowDesired = serde_json::from_value(twice).unwrap();
        assert_eq!(twice.validate().unwrap_err().path, "cases[1].case_id");
        let mut repeated = data.clone();
        repeated["revoked_ticket_ids"] = json!([id_a, id_a]);
        let repeated: ShadowDesired = serde_json::from_value(repeated).unwrap();
        assert!(repeated.validate().is_err());
        let mut zero = data.clone();
        zero["telemetry"]["period_s"] = json!(0);
        let zero: ShadowDesired = serde_json::from_value(zero).unwrap();
        assert_eq!(zero.validate().unwrap_err().path, "telemetry.period_s");
        let mut bad_version = data;
        bad_version["withdrawn_cases"][0]["case_version"] = json!(0);
        let bad_version: ShadowDesired = serde_json::from_value(bad_version).unwrap();
        assert!(bad_version.validate().is_err());
    }

    #[test]
    fn presence_rules() {
        let at = ts("2026-01-15T09:00:00Z");
        let version = Semver::parse("0.1.0").unwrap();
        let online = Presence::online(at.clone(), version.clone());
        let will = Presence::last_will(at.clone(), version.clone());
        let bye = Presence::graceful_shutdown(at.clone(), version.clone());
        for p in [&online, &will, &bye] {
            p.validate().unwrap();
        }
        assert_eq!(will.reason, PresenceReason::ConnectionLost);
        assert_eq!(bye.reason, PresenceReason::GracefulShutdown);
        let mut wrong = online.clone();
        wrong.reason = PresenceReason::ConnectionLost;
        assert!(wrong.validate().is_err());
        let mut wrong = will.clone();
        wrong.reason = PresenceReason::Connected;
        assert!(wrong.validate().is_err());

        // A late offline of an older connection does not mark the table as disconnected.
        let newer = ts("2026-01-15T09:10:00Z");
        assert!(will.is_stale_offline(&newer));
        assert!(!will.is_stale_offline(&at));
        assert!(!online.is_stale_offline(&newer));
    }

    #[test]
    fn reported_state_rules() {
        let sha = "cd".repeat(32);
        let id = "11111111-2222-4333-8444-555555555555";
        let reported = json!({
            "version": 4,
            "desired_version_applied": 12,
            "desired_ignored_fields": ["alpha_feature"],
            "desired_error": null,
            "sim": {"quality": "high"},
            "telemetry": {"period_s": 10},
            "cases": [{"case_id": id, "case_version": 1, "manifest_sha256": sha,
                       "sync_state": "failed", "bytes_done": 10, "bytes_total": null,
                       "error": "hash_mismatch"}],
            "tickets": [{"payload_sha256": sha, "ticket_id": id, "status": "accepted",
                         "error": null, "revoked": false},
                        {"payload_sha256": sha, "ticket_id": null, "status": "rejected",
                         "error": "signature_invalid", "revoked": false}],
            "software": {"channel": "stable", "version": "0.1.0", "ota_state": "idle",
                         "ota_target_version": null, "ota_error": null},
            "peripheral": {"connected": false, "stop_asserted": true, "fw_version": "1.2.3",
                           "hw_rev": 2, "device_serial": 4_000_000_000u32,
                           "watchdog_reset": false, "host_timeout": false},
            "runtime": {"state": "idle", "version": "0.1.0", "session_id": null,
                        "active_case": null},
            "storage": {"total_bytes": 1000, "free_bytes": 500, "case_store_bytes": 100,
                        "queue_bytes": 0, "queue_messages": 0, "pending_session_logs": 0},
        });
        let parsed: ShadowReported = serde_json::from_value(reported.clone()).unwrap();
        parsed.validate().unwrap();
        assert_eq!(parsed.cases[0].case_ref().case_version, 1);
        let text = serde_json::to_string(&parsed).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            reported
        );

        let check = |pointer: &str, value: serde_json::Value| {
            let mut doc = reported.clone();
            *doc.pointer_mut(pointer).unwrap() = value;
            serde_json::from_value::<ShadowReported>(doc)
                .map_err(|e| e.to_string())
                .and_then(|r| r.validate().map_err(|e| e.to_string()))
        };
        assert!(check("/cases/0/error", json!(null)).is_err());
        assert!(check("/cases/0/sync_state", json!("synced")).is_err());
        assert!(check("/tickets/0/error", json!("wrong_device")).is_err());
        assert!(check("/tickets/0/ticket_id", json!(null)).is_err());
        assert!(check("/tickets/1/error", json!(null)).is_err());
        assert!(check("/peripheral/stop_asserted", json!(false)).is_err());
        assert!(check("/peripheral/fw_version", json!("1.2")).is_err());
        assert!(check("/peripheral/fw_version", json!("1.2.3456")).is_err());
        assert!(check("/peripheral/fw_version", json!("1.2.x")).is_err());
        assert!(check("/peripheral/hw_rev", json!(256)).is_err());
        assert!(check("/software/ota_error", json!("")).is_err());
        assert!(check("/software/ota_state", json!("paused")).is_err());
        assert!(check("/desired_ignored_fields", json!(["a", "a"])).is_err());
        assert!(check("/desired_ignored_fields", json!(["Bad"])).is_err());
        assert!(check("/version", json!(0)).is_err());
        assert!(check(
            "/desired_error",
            json!({"version": 13, "code": "invalid_message", "message": ""})
        )
        .is_err());
        assert!(check(
            "/desired_error",
            json!({"version": 13, "code": "apply_failed", "message": "runtime refused"})
        )
        .is_ok());
        assert!(check("/peripheral/connected", json!(true)).is_ok());
    }

    #[test]
    fn ota_state_machine_follows_the_table() {
        use OtaState as S;
        let allowed = [
            (S::Idle, S::Downloading),
            (S::Downloading, S::Verifying),
            (S::Downloading, S::Failed),
            (S::Verifying, S::Staged),
            (S::Verifying, S::Failed),
            (S::Staged, S::Applying),
            (S::Applying, S::Confirming),
            (S::Applying, S::RolledBack),
            (S::Confirming, S::Idle),
            (S::Confirming, S::RolledBack),
            (S::Failed, S::Downloading),
            (S::RolledBack, S::Downloading),
        ];
        for &from in S::ALL {
            for &to in S::ALL {
                assert_eq!(
                    from.can_transition_to(to),
                    allowed.contains(&(from, to)),
                    "{from} -> {to}"
                );
            }
        }
    }

    #[test]
    fn events_and_alarm_rules() {
        let id = "11111111-2222-4333-8444-555555555555";
        let alarm = json!({
            "event": "alarm", "event_id": id, "occurred_at": "2026-01-15T09:00:00Z",
            "code": "peripheral_lost", "severity": "critical", "state": "cleared",
            "message": "link restored", "session_id": null,
        });
        let event: DeviceEvent = serde_json::from_value(alarm.clone()).unwrap();
        event.validate().unwrap();
        assert_eq!(event.name(), "alarm");
        assert_eq!(event.event_id().to_string(), id);
        assert_eq!(event.occurred_at(), &ts("2026-01-15T09:00:00Z"));
        let text = serde_json::to_string(&event).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            alarm
        );

        // Single-occurrence alarms are never cleared.
        for &code in AlarmCode::ALL {
            let mut doc = alarm.clone();
            doc["code"] = json!(code.as_str());
            let event: DeviceEvent = serde_json::from_value(doc).unwrap();
            assert_eq!(
                event.validate().is_err(),
                code.is_single_occurrence(),
                "{code}"
            );
        }
        assert_eq!(
            AlarmCode::ALL
                .iter()
                .filter(|c| c.is_single_occurrence())
                .count(),
            6
        );

        let ended = json!({
            "event": "session_ended", "event_id": id, "occurred_at": "2026-01-15T09:30:00Z",
            "session_id": id, "reason": "completed", "duration_s": 1800.5, "record_count": 2,
            "last_record_sha256": "ef".repeat(32),
        });
        let event: DeviceEvent = serde_json::from_value(ended.clone()).unwrap();
        event.validate().unwrap();
        let mut one = ended.clone();
        one["record_count"] = json!(1);
        assert!(serde_json::from_value::<DeviceEvent>(one)
            .unwrap()
            .validate()
            .is_err());
        let mut long = ended.clone();
        long["duration_s"] = json!(604_801);
        assert!(serde_json::from_value::<DeviceEvent>(long)
            .unwrap()
            .validate()
            .is_err());
        // The members of one event are not accepted in another.
        let mut mixed = ended;
        mixed["code"] = json!("peripheral_lost");
        assert!(serde_json::from_value::<DeviceEvent>(mixed).is_err());
        let mut unknown = alarm;
        unknown["event"] = json!("reboot");
        assert!(serde_json::from_value::<DeviceEvent>(unknown).is_err());
    }

    #[test]
    fn command_requests_round_trip_for_every_name() {
        let base = |name: &str, params: serde_json::Value| {
            let mut data = ping_data();
            data["name"] = json!(name);
            data["params"] = params;
            data
        };
        let envelope_json =
            json!({"payload": "e30", "sig": "A".repeat(86), "key_id": "release-key-1"});
        let cases = [
            base("ping", json!({})),
            base("sync_cases", json!({"reverify": true})),
            base("run_self_test", json!({"tests": ["clock", "storage"]})),
            base(
                "collect_diagnostics",
                json!({"include_logs": false, "max_bytes": 1024}),
            ),
            base("start_ota", json!({"manifest": envelope_json})),
        ];
        let mut names = Vec::new();
        for data in cases {
            let request: CommandRequest = serde_json::from_value(data.clone()).unwrap();
            names.push(request.command.name());
            let text = serde_json::to_string(&request).unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&text).unwrap(),
                data
            );
        }
        assert_eq!(names, DeviceCommandName::ALL);

        let decode = |data: serde_json::Value| {
            serde_json::from_value::<CommandRequest>(data)
                .map_err(|e| e.to_string())
                .and_then(|r| r.validate().map_err(|e| e.to_string()))
        };
        assert!(decode(base("ping", json!({"x": 1}))).is_err());
        assert!(decode(base("ping", json!(null))).is_err());
        assert!(decode(base("sync_cases", json!({}))).is_err());
        assert!(decode(base("run_self_test", json!({"tests": []}))).is_err());
        assert!(decode(base("run_self_test", json!({"tests": ["clock", "clock"]}))).is_err());
        assert!(decode(base("run_self_test", json!({"tests": ["network"]}))).is_err());
        assert!(decode(base(
            "collect_diagnostics",
            json!({"include_logs": true, "max_bytes": 1023})
        ))
        .is_err());
        assert!(decode(base(
            "collect_diagnostics",
            json!({"include_logs": true, "max_bytes": 1_073_741_825u32})
        ))
        .is_err());
        assert!(decode(base(
            "collect_diagnostics",
            json!({"include_logs": true, "max_bytes": 1_073_741_824u32})
        ))
        .is_ok());
        assert!(decode(base("start_ota", json!({"manifest": {"payload": "e30"}}))).is_err());
        assert!(decode(base("reboot", json!({}))).is_err());

        let request: CommandRequest = serde_json::from_value(ping_data()).unwrap();
        assert!(!request.is_expired_at(&ts("2026-01-15T09:04:59.999Z")));
        assert!(request.is_expired_at(&ts("2026-01-15T09:05:00Z")));
        assert!(request.is_expired_at(&ts("2026-01-15T09:05:01Z")));
    }

    #[test]
    fn command_response_rules() {
        let accepted = CommandResponse::accepted(cmd());
        accepted.validate().unwrap();
        assert!(!accepted.status.is_terminal());
        let done = CommandResponse::terminal(
            cmd(),
            CommandResponseStatus::Succeeded,
            detail_code::OK,
            "",
            ts("2026-01-15T09:00:01Z"),
        )
        .with_result(
            json!({"synced": 2, "failed": 0})
                .as_object()
                .unwrap()
                .clone(),
        );
        done.validate().unwrap();
        let text = serde_json::to_string(&done).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["detail"]["result"]["synced"], json!(2));
        assert_eq!(
            serde_json::from_value::<CommandResponse>(value).unwrap(),
            done
        );
        // No `result` member unless there is a result; an explicit null is not accepted.
        let text = serde_json::to_string(&accepted).unwrap();
        assert!(!text.contains("result"), "{text}");
        let with_null = json!({"cmd_id": CMD, "status": "accepted",
            "detail": {"code": "ok", "message": "", "result": null}, "finished_at": null});
        assert!(serde_json::from_value::<CommandResponse>(with_null).is_err());

        let mut wrong = accepted.clone();
        wrong.finished_at = Some(ts("2026-01-15T09:00:01Z"));
        assert!(wrong.validate().is_err());
        let mut wrong = done.clone();
        wrong.finished_at = None;
        assert!(wrong.validate().is_err());
        let mut wrong = done.clone();
        wrong.detail.code = "Not A Code".to_owned();
        assert!(wrong.validate().is_err());
        let mut wrong = done.clone();
        wrong.detail.result = Some((0..65).map(|i| (format!("k{i}"), json!(i))).collect());
        assert!(wrong.validate().is_err());
        // A code of a later revision is accepted as long as it matches the pattern.
        let mut newer = done;
        newer.detail.code = "some_future_code".to_owned();
        newer.validate().unwrap();
        for code in detail_code::ALL {
            assert!(check::snake_name(code, 63), "{code}");
        }
        for &status in CommandResponseStatus::ALL {
            assert_eq!(
                status.is_terminal(),
                status != CommandResponseStatus::Accepted
            );
        }
    }

    #[test]
    fn telemetry_rules() {
        let metrics = json!({
            "period_s": 10, "uptime_s": 3600,
            "system": {"cpu_load_ratio": 0.25, "mem_used_bytes": null, "mem_total_bytes": 8,
                       "temperature_c": -5.5},
            "runtime": {"state": "session_active", "ticks_total": 100, "tick_overruns_total": 1,
                        "frames_emitted_total": 99, "ws_clients": 2},
            "tracking": {"hand_frames_total": 5, "tracking_losses_total": 0},
            "peripheral": {"connected": true, "frames_ok_total": 9, "frames_rejected_total": 0,
                           "link_losses_total": 0},
            "queue": {"pending_messages": 0, "pending_bytes": 0, "dropped_total": 0},
            "mqtt": {"reconnects_total": 1, "discarded_total": 0},
        });
        let parsed: TelemetryMetrics = serde_json::from_value(metrics.clone()).unwrap();
        parsed.validate().unwrap();
        let text = serde_json::to_string(&parsed).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            metrics
        );
        let check = |pointer: &str, value: serde_json::Value| {
            let mut doc = metrics.clone();
            *doc.pointer_mut(pointer).unwrap() = value;
            serde_json::from_value::<TelemetryMetrics>(doc)
                .map_err(|e| e.to_string())
                .and_then(|r| r.validate().map_err(|e| e.to_string()))
        };
        assert!(check("/system/cpu_load_ratio", json!(1.01)).is_err());
        assert!(check("/system/temperature_c", json!(201)).is_err());
        assert!(check("/runtime/ticks_total", json!(-1)).is_err());
        assert!(check("/runtime/ws_clients", json!("2")).is_err());
        assert!(check("/runtime/ws_clients", json!(1025)).is_err());
        assert!(check("/period_s", json!(3601)).is_err());
        assert!(check("/mqtt/discarded_total", json!(9_007_199_254_740_992u64)).is_err());
        assert!(check("/system/cpu_load_ratio", json!(null)).is_ok());

        let latency = json!({
            "window_start": "2026-01-15T09:00:00Z", "window_s": 10, "session_id": null,
            "stages": [], "targets": {"runtime_p95_us": 10000, "end_to_end_p95_us": 80000},
            "runtime_target_met": null,
        });
        let parsed: TelemetryLatency = serde_json::from_value(latency.clone()).unwrap();
        parsed.validate().unwrap();
        let mut zero = latency.clone();
        zero["window_s"] = json!(0);
        assert!(serde_json::from_value::<TelemetryLatency>(zero)
            .unwrap()
            .validate()
            .is_err());
        let stage = json!({"stage": "sim_step", "count": 1, "min_us": 1, "mean_us": 1,
                           "p50_us": 1, "p95_us": 1, "p99_us": 1, "max_us": 1});
        let mut eight = latency;
        eight["stages"] = json!(vec![stage; 8]);
        assert!(serde_json::from_value::<TelemetryLatency>(eight)
            .unwrap()
            .validate()
            .is_err());
    }
}
