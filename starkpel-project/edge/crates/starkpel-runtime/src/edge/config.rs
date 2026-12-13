//! Configuration of the `starkpel-edge` process (`EdgeConfig`, TOML): the engine
//! configuration of part A under `[runtime]`, plus the server, the real-time loop, the input
//! adapters, the case to load, the display description and the optional IoT agent.
//!
//! Every number is a **provisional design target**, not a measured value. Unknown fields are
//! rejected.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use starkpel_agent::config::TrustedKey;
use starkpel_lightfield::{
    ClipDepthRange, PixelOrigin, QuiltLayout, QuiltOrder, QuiltParams, RigPose, ViewPlacement,
    ViewRig, ViewRigParams, ViewSetDescription, ViewSpacing,
};
use thiserror::Error;

use crate::config::{BundleSignaturePolicy, ConfigError, RuntimeConfig};

/// Why an [`EdgeConfig`] was rejected.
#[derive(Debug, Error)]
pub enum EdgeConfigError {
    /// The file could not be read.
    #[error("cannot read {path}: {source}")]
    Read {
        /// File.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// Not valid TOML for this structure.
    #[error("configuration is not valid TOML for EdgeConfig: {0}")]
    Parse(String),
    /// The `[runtime]` section is invalid.
    #[error("[runtime]: {0}")]
    Runtime(#[from] ConfigError),
    /// Another value is invalid.
    #[error("configuration field `{field}`: {reason}")]
    Invalid {
        /// Dotted path of the field.
        field: &'static str,
        /// What is wrong.
        reason: String,
    },
}

fn invalid(field: &'static str, reason: impl Into<String>) -> EdgeConfigError {
    EdgeConfigError::Invalid {
        field,
        reason: reason.into(),
    }
}

/// HTTP / WebSocket server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ServerConfig {
    /// Listening address. `127.0.0.1` by default: the protocol has no authentication
    /// (`specs/ws-protocol.md`, «Límites»). Port 0 picks a free port.
    pub bind: SocketAddr,
    /// Simultaneous WebSocket connections at most; more are refused with HTTP 503.
    pub max_connections: u32,
    /// Kernel send buffer of each connection, bytes (the kernel may double it). Bounds how
    /// much a client that reads slowly can fall behind before frames are dropped for it.
    pub send_buffer_bytes: u32,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], 8765)),
            max_connections: 16,
            send_buffer_bytes: 262_144,
        }
    }
}

/// Real-time loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RtConfig {
    /// Late ticks run back to back in one iteration before the schedule is shifted (and the
    /// ticks still missing are counted as lost). 0 shifts at once.
    pub max_catchup_steps: u32,
    /// Capacity of the queue from the loop to the output fan-out (Q7 of `docs/07`).
    pub output_queue: u32,
    /// Capacity of the hand-frame queue into the loop (Q1; the oldest frame is dropped).
    pub hand_queue: u32,
    /// Capacity of the command queue into the loop (Q3; a full queue refuses the sender).
    pub command_queue: u32,
}

impl Default for RtConfig {
    fn default() -> Self {
        Self {
            max_catchup_steps: 2,
            output_queue: 1024,
            hand_queue: 8,
            command_queue: 64,
        }
    }
}

/// Source of hand frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandsAdapter {
    /// `hand_frame` messages of the `controller` WebSocket connection.
    Websocket,
    /// No hand input (observers only).
    None,
}

/// Source of the peripheral levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeripheralAdapter {
    /// `peripheral_state` messages of the `controller` connection, read directly.
    Websocket,
    /// A node simulated in Rust (`starkpel-hid::SimNode`) behind the serial protocol; its
    /// switches follow the `peripheral_state` messages of the `controller` connection.
    SimNode,
    /// The serial protocol over TCP (the firmware's `pedal-node-sim` executable).
    Tcp,
    /// No peripheral: it stays lost (stop asserted).
    None,
}

/// Input adapters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct IoConfig {
    /// Hands.
    pub hands: HandsAdapter,
    /// Peripheral.
    pub peripheral: PeripheralAdapter,
    /// Address of the node for [`PeripheralAdapter::Tcp`].
    pub peripheral_tcp_addr: Option<SocketAddr>,
    /// Pause between two rounds of the `hid-io` thread, milliseconds.
    pub hid_poll_ms: u32,
}

impl Default for IoConfig {
    fn default() -> Self {
        Self {
            hands: HandsAdapter::Websocket,
            peripheral: PeripheralAdapter::Websocket,
            peripheral_tcp_addr: None,
            hid_poll_ms: 2,
        }
    }
}

/// Case loaded at start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct CaseConfig {
    /// Bundle directory; `None` starts without a case (`idle`, `no_case_loaded`).
    pub bundle_dir: Option<PathBuf>,
    /// Public key file of the bundle signer (`<name>.pub.json` or 64 hexadecimal characters).
    /// Required unless `runtime.bundle_signature = "allow_unsigned"`.
    pub pubkey: Option<PathBuf>,
}

/// Geometry announced in `hello.display.view_set`. Defaults: the parameters of
/// `contracts/examples/valid/view-set-description/rig-8-views-quilt-4x2.json`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DisplayConfig {
    /// Multi-view rig.
    pub rig: ViewRigParams,
    /// Quilt layout (always present in `hello`).
    pub quilt: QuiltParams,
    /// Clip depth convention of the matrices.
    pub clip_depth: ClipDepthRange,
    /// Pixel origin of the quilt rectangles.
    pub pixel_origin: PixelOrigin,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            rig: ViewRigParams {
                view_count: 8,
                view_cone_rad: 0.698_131_7,
                focal_distance_m: 0.694_622_2,
                vertical_fov_rad: 0.349_065_84,
                aspect_ratio: 1.777_777_8,
                near_m: 0.2,
                far_m: 2.0,
                center_pose: RigPose {
                    position: Vec3::new(0.0, 0.45, 0.6),
                    orientation: Quat::from_xyzw(-0.260_979_95, 0.0, 0.0, 0.965_344_2),
                },
                spacing: ViewSpacing::EqualAngle,
                placement: ViewPlacement::EdgeAligned,
            },
            quilt: QuiltParams {
                columns: 4,
                rows: 2,
                width_px: 2048,
                height_px: 1024,
                view_count: 8,
                order: QuiltOrder::BottomLeft,
            },
            clip_depth: ClipDepthRange::NegativeOneToOne,
            pixel_origin: PixelOrigin::BottomLeft,
        }
    }
}

impl DisplayConfig {
    /// The view-set description (validated by `starkpel-lightfield`).
    ///
    /// # Errors
    /// The rig or the quilt is rejected.
    pub fn describe(&self) -> Result<ViewSetDescription, String> {
        let rig = ViewRig::new(self.rig).map_err(|e| e.to_string())?;
        let layout = QuiltLayout::new(self.quilt).map_err(|e| e.to_string())?;
        let description = rig
            .describe(self.clip_depth)
            .with_quilt(&layout, self.pixel_origin)
            .map_err(|e| e.to_string())?;
        description.validate().map_err(|e| e.to_string())?;
        Ok(description)
    }
}

/// TLS files of the agent's MQTT connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentTlsConfig {
    /// CA certificate(s) of the broker (PEM).
    pub ca_pem: PathBuf,
    /// Device certificate chain (PEM).
    pub client_cert_pem: Option<PathBuf>,
    /// Device private key (PEM, PKCS#8).
    pub client_key_pem: Option<PathBuf>,
}

/// IoT agent (`starkpel-agent`). Without this section, or with `enabled = false`, the runtime
/// works the same without a broker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSection {
    /// Start the agent.
    pub enabled: bool,
    /// Tenant identifier.
    pub tenant_id: String,
    /// Device identifier (also the MQTT client id).
    pub device_id: String,
    /// Persistent state of the agent.
    pub data_dir: PathBuf,
    /// Broker host.
    pub mqtt_host: String,
    /// Broker port.
    pub mqtt_port: u16,
    /// TLS; `None` for plain TCP (development only).
    #[serde(default)]
    pub tls: Option<AgentTlsConfig>,
    /// Trusted keys of the tenant (tickets, bundles, OTA).
    #[serde(default)]
    pub trusted_keys: Vec<TrustedKey>,
    /// Period of the session-permit refresh from the ticket store, milliseconds.
    #[serde(default = "default_permit_refresh_ms")]
    pub permit_refresh_ms: u32,
    /// The board has a battery-backed real-time clock (its wall clock is trusted from boot).
    /// Otherwise tickets authorize nothing until the clock is marked synchronised.
    #[serde(default)]
    pub clock_rtc_backed: bool,
    /// Control-plane HTTP access (case download, session-log upload). Without it the agent
    /// neither syncs cases nor uploads session logs.
    #[serde(default)]
    pub http: Option<AgentHttpSection>,
}

/// Control-plane HTTP settings of the agent (`[agent.http]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentHttpSection {
    /// Base URL including the API prefix, e.g. `https://control.example/api/v1`.
    pub base_url: String,
    /// CA certificate(s) trusted for HTTPS (PEM). The client trusts only these roots.
    #[serde(default)]
    pub ca_pem: Option<PathBuf>,
    /// File holding a static bearer token (development: the device-token exchange of
    /// `docs/08` is not implemented by the agent). Read once at start, surrounding white
    /// space removed.
    #[serde(default)]
    pub bearer_token_file: Option<PathBuf>,
    /// Accept an `http://` base URL (development and tests on this machine only).
    #[serde(default)]
    pub allow_http: bool,
    /// Timeout of one request, seconds.
    #[serde(default = "default_http_timeout_s")]
    pub request_timeout_s: u32,
}

const fn default_permit_refresh_ms() -> u32 {
    2000
}

const fn default_http_timeout_s() -> u32 {
    60
}

/// Complete configuration of `starkpel-edge`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct EdgeConfig {
    /// Engine configuration (part A).
    pub runtime: RuntimeConfig,
    /// HTTP / WebSocket server.
    pub server: ServerConfig,
    /// Real-time loop.
    pub rt: RtConfig,
    /// Input adapters.
    pub io: IoConfig,
    /// Case loaded at start.
    pub case: CaseConfig,
    /// Display description.
    pub display: DisplayConfig,
    /// IoT agent.
    pub agent: Option<AgentSection>,
}

impl EdgeConfig {
    /// Parses and validates a TOML document. Relative paths stay relative to the working
    /// directory; [`EdgeConfig::load`] resolves them against the file's directory.
    ///
    /// # Errors
    /// See [`EdgeConfigError`].
    pub fn from_toml(text: &str) -> Result<Self, EdgeConfigError> {
        let config: EdgeConfig =
            toml::from_str(text).map_err(|e| EdgeConfigError::Parse(e.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    /// Reads a file; relative paths in it are taken from the file's directory.
    ///
    /// # Errors
    /// See [`EdgeConfigError`].
    pub fn load(path: &Path) -> Result<Self, EdgeConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| EdgeConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let mut config = Self::from_toml(&text)?;
        if let Some(base) = path.parent() {
            config.resolve_paths(base);
        }
        Ok(config)
    }

    /// Makes every relative path absolute against `base`.
    pub fn resolve_paths(&mut self, base: &Path) {
        let fix = |p: &mut PathBuf| {
            if p.is_relative() {
                *p = base.join(&*p);
            }
        };
        fix(&mut self.runtime.paths.sessions_dir);
        fix(&mut self.runtime.paths.cases_dir);
        if let Some(p) = self.case.bundle_dir.as_mut() {
            fix(p);
        }
        if let Some(p) = self.case.pubkey.as_mut() {
            fix(p);
        }
        if let Some(agent) = self.agent.as_mut() {
            fix(&mut agent.data_dir);
            if let Some(tls) = agent.tls.as_mut() {
                fix(&mut tls.ca_pem);
                if let Some(p) = tls.client_cert_pem.as_mut() {
                    fix(p);
                }
                if let Some(p) = tls.client_key_pem.as_mut() {
                    fix(p);
                }
            }
            if let Some(http) = agent.http.as_mut() {
                if let Some(p) = http.ca_pem.as_mut() {
                    fix(p);
                }
                if let Some(p) = http.bearer_token_file.as_mut() {
                    fix(p);
                }
            }
        }
    }

    /// Checks the values.
    ///
    /// # Errors
    /// See [`EdgeConfigError`].
    pub fn validate(&self) -> Result<(), EdgeConfigError> {
        self.runtime.validate()?;
        if self.server.max_connections == 0 || self.server.max_connections > 1024 {
            return Err(invalid("server.max_connections", "must be 1 to 1024"));
        }
        if !(4096..=16_777_216).contains(&self.server.send_buffer_bytes) {
            return Err(invalid(
                "server.send_buffer_bytes",
                "must be 4096 to 16777216",
            ));
        }
        if self.rt.max_catchup_steps > 16 {
            return Err(invalid("rt.max_catchup_steps", "must be 0 to 16"));
        }
        if !(16..=65_536).contains(&self.rt.output_queue) {
            return Err(invalid("rt.output_queue", "must be 16 to 65536"));
        }
        if !(1..=1024).contains(&self.rt.hand_queue) {
            return Err(invalid("rt.hand_queue", "must be 1 to 1024"));
        }
        if !(1..=4096).contains(&self.rt.command_queue) {
            return Err(invalid("rt.command_queue", "must be 1 to 4096"));
        }
        if !(1..=50).contains(&self.io.hid_poll_ms) {
            return Err(invalid("io.hid_poll_ms", "must be 1 to 50"));
        }
        if self.io.peripheral == PeripheralAdapter::Tcp && self.io.peripheral_tcp_addr.is_none() {
            return Err(invalid(
                "io.peripheral_tcp_addr",
                "required with peripheral = \"tcp\"",
            ));
        }
        if self.case.bundle_dir.is_some()
            && self.case.pubkey.is_none()
            && self.runtime.bundle_signature.0 == BundleSignaturePolicy::Required
        {
            return Err(invalid(
                "case.pubkey",
                "required unless runtime.bundle_signature = \"allow_unsigned\"",
            ));
        }
        self.display.describe().map_err(|e| invalid("display", e))?;
        if let Some(agent) = &self.agent {
            if agent.enabled {
                starkpel_core::ids::TenantId::new(&agent.tenant_id)
                    .map_err(|e| invalid("agent.tenant_id", e.to_string()))?;
                starkpel_core::ids::DeviceId::new(&agent.device_id)
                    .map_err(|e| invalid("agent.device_id", e.to_string()))?;
                if !(100..=600_000).contains(&agent.permit_refresh_ms) {
                    return Err(invalid("agent.permit_refresh_ms", "must be 100 to 600000"));
                }
                if let Some(http) = &agent.http {
                    let https = http.base_url.starts_with("https://");
                    if !https && !(http.allow_http && http.base_url.starts_with("http://")) {
                        return Err(invalid(
                            "agent.http.base_url",
                            "must start with https:// (http:// only with allow_http = true)",
                        ));
                    }
                    if !(1..=600).contains(&http.request_timeout_s) {
                        return Err(invalid("agent.http.request_timeout_s", "must be 1 to 600"));
                    }
                }
            }
        }
        Ok(())
    }

    /// The agent section, when the agent is enabled.
    #[must_use]
    pub fn agent_enabled(&self) -> Option<&AgentSection> {
        self.agent.as_ref().filter(|a| a.enabled)
    }
}
