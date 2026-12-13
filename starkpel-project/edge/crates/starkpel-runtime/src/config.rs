//! Runtime configuration (`RuntimeConfig`), read from TOML.
//!
//! Every number here is a **provisional design target** (to be validated with hardware and
//! users), not a measured value. Fields not named in the TOML document take their default;
//! unknown fields are rejected.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use starkpel_core::common::{LatencyTargets, Quality, SessionUser};
use starkpel_core::Validate;
use starkpel_gesture::GestureConfig;
use thiserror::Error;

/// Why a configuration was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConfigError {
    /// The TOML text could not be parsed or has the wrong shape (unknown or mistyped field).
    #[error("configuration is not valid TOML for RuntimeConfig: {0}")]
    Parse(String),
    /// A value is outside its documented range.
    #[error("configuration field `{field}`: {reason}")]
    Invalid {
        /// Dotted path of the field.
        field: &'static str,
        /// What is wrong.
        reason: String,
    },
}

fn invalid(field: &'static str, reason: impl Into<String>) -> ConfigError {
    ConfigError::Invalid {
        field,
        reason: reason.into(),
    }
}

/// Step and frame rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RatesConfig {
    /// Fixed simulation steps per second (1 to 1000; 120 by default).
    pub tick_rate_hz: u32,
    /// `scene_state` frames per second (1 to `tick_rate_hz`; 60 by default). Frames are
    /// produced on a schedule counted in ticks, never on the wall clock.
    pub frame_rate_hz: u32,
}

impl Default for RatesConfig {
    fn default() -> Self {
        Self {
            tick_rate_hz: 120,
            frame_rate_hz: 60,
        }
    }
}

/// Tissue simulation settings.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SimSettingsConfig {
    /// Configured quality (`low` 4, `medium` 8, `high` 16 substeps per step).
    pub quality: Quality,
    /// Velocity damping rate of the tissue in 1/s (the case manifest has no damping field).
    pub damping_per_s: f32,
    /// Radius of the tissue grabbed by a `retract` action, metres (case frame).
    pub grab_radius_m: f32,
    /// XPBD compliance of the grab attachment, m/N.
    pub grab_compliance: f32,
    /// Stretch ratio above which a step reports over-stretch (warning only).
    pub stretch_limit: f32,
    /// Gravity in the case frame, m/s^2 (zero by default: the reference scenario has no
    /// preferred direction).
    pub gravity: [f32; 3],
    /// Live tissue length along a probe line at or below which the wall counts as perforated,
    /// metres.
    pub perforation_epsilon_m: f32,
}

impl Default for SimSettingsConfig {
    fn default() -> Self {
        Self {
            quality: Quality::Medium,
            damping_per_s: 2.0,
            grab_radius_m: 0.004,
            grab_compliance: 1.0e-3,
            stretch_limit: 1.5,
            gravity: [0.0, 0.0, 0.0],
            perforation_epsilon_m: 1.0e-6,
        }
    }
}

/// Latency degradation policy (`docs/07-borde-tiempo-real.md`, section 4). The engine only
/// evaluates it over measurements that enter as data ([`crate::LatencyObservation`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DegradePolicyConfig {
    /// Evaluate the policy at all (off: the quality only changes through `sim_config`
    /// inputs, as during a replay).
    pub enabled: bool,
    /// Tick compute time whose p95 over the window triggers criterion B, microseconds.
    pub tick_compute_p95_limit_us: u64,
    /// Ticks over `tick_compute_p95_limit_us` within the window that also trigger
    /// criterion B.
    pub tick_compute_over_limit_count: u32,
    /// Minimum separation between two quality changes, milliseconds (counted in ticks).
    pub min_change_interval_ms: u32,
    /// Healthy time needed before raising the quality one level, milliseconds (in ticks).
    pub recovery_hold_ms: u32,
    /// Tick compute p95 below which the window counts as healthy for recovery, microseconds.
    pub recovery_tick_p95_below_us: u64,
}

impl Default for DegradePolicyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            tick_compute_p95_limit_us: 6_000,
            tick_compute_over_limit_count: 12,
            min_change_interval_ms: 5_000,
            recovery_hold_ms: 30_000,
            recovery_tick_p95_below_us: 3_000,
        }
    }
}

/// Latency probes and targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LatencyConfig {
    /// Design targets reported in `latency_report` (provisional: 10 ms runtime p95, 80 ms
    /// end-to-end p95).
    pub runtime_p95_us: u64,
    /// End-to-end target, reported only as a reference (the display is not measurable).
    pub end_to_end_p95_us: u64,
    /// Window of `latency_report`, milliseconds.
    pub report_window_ms: u32,
    /// Window of the degradation policy, ticks (240 = 2 s at 120 Hz).
    pub policy_window_ticks: u32,
    /// Number of slots the sliding windows are divided into.
    pub window_slots: u32,
}

impl Default for LatencyConfig {
    fn default() -> Self {
        Self {
            runtime_p95_us: LatencyTargets::PROVISIONAL.runtime_p95_us,
            end_to_end_p95_us: LatencyTargets::PROVISIONAL.end_to_end_p95_us,
            report_window_ms: 1_000,
            policy_window_ticks: 240,
            window_slots: 10,
        }
    }
}

impl LatencyConfig {
    /// The targets as the contract carries them.
    #[must_use]
    pub const fn targets(&self) -> LatencyTargets {
        LatencyTargets {
            runtime_p95_us: self.runtime_p95_us,
            end_to_end_p95_us: self.end_to_end_p95_us,
        }
    }
}

/// Session log writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RecordingConfig {
    /// A `state_hash` record every this many ticks (120 = 1 s at 120 Hz).
    pub state_hash_every_ticks: u32,
    /// Hand the buffered lines to the operating system at least this often, milliseconds of
    /// the runtime clock.
    pub flush_interval_ms: u32,
    /// Force the file to disk at least this often, milliseconds of the runtime clock (and
    /// always at `session_end`).
    pub sync_interval_ms: u32,
    /// Committed actions kept for `undo`.
    pub undo_depth: u32,
}

impl Default for RecordingConfig {
    fn default() -> Self {
        Self {
            state_hash_every_ticks: 120,
            flush_interval_ms: 100,
            sync_interval_ms: 1_000,
            undo_depth: 32,
        }
    }
}

/// Session policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SessionConfig {
    /// A verified rehearsal ticket is required (`hello.session.ticket_required`). When false,
    /// part B may grant a local development permit with `dev_authorized_users`.
    pub ticket_required: bool,
    /// Users of the local development permit (only used when `ticket_required` is false).
    pub dev_authorized_users: Vec<SessionUser>,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            ticket_required: true,
            dev_authorized_users: Vec::new(),
        }
    }
}

/// Input adapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct InputConfig {
    /// Without a peripheral update for this long, the simulated peripheral is lost
    /// (`hello.inputs.peripheral_timeout_ms`).
    pub peripheral_timeout_ms: u32,
    /// Hand frames consumed per tick at most (older ones beyond it are dropped and counted).
    pub max_hand_frames_per_tick: u32,
    /// Commands evaluated per tick at most (the rest wait for the next tick).
    pub max_commands_per_tick: u32,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            peripheral_timeout_ms: 100,
            max_hand_frames_per_tick: 4,
            max_commands_per_tick: 8,
        }
    }
}

/// Signature policy for case bundles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BundleSignaturePolicy {
    /// The Ed25519 signature must verify (production).
    Required,
    /// Development only: an unsigned bundle loads, marked as not verified.
    AllowUnsigned,
}

/// Where things live on disk (used by part B and by [`crate::SessionRecorder`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PathsConfig {
    /// Directory of the session logs (`<session_id>.jsonl`).
    pub sessions_dir: PathBuf,
    /// Directory of the local content-addressed case store.
    pub cases_dir: PathBuf,
}

impl Default for PathsConfig {
    fn default() -> Self {
        Self {
            sessions_dir: PathBuf::from("sessions"),
            cases_dir: PathBuf::from("cases"),
        }
    }
}

/// Scene limits.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SceneConfig {
    /// Smallest model scale.
    pub scale_min: f32,
    /// Largest model scale.
    pub scale_max: f32,
}

impl Default for SceneConfig {
    fn default() -> Self {
        Self {
            scale_min: 0.1,
            scale_max: 10.0,
        }
    }
}

/// Complete configuration of the runtime.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct RuntimeConfig {
    /// Step and frame rates.
    pub rates: RatesConfig,
    /// Tissue simulation.
    pub sim: SimSettingsConfig,
    /// Gesture recognition and interaction (`starkpel-gesture`). Its
    /// `interaction.tick_rate_hz` must equal `rates.tick_rate_hz`.
    pub gesture: GestureConfig,
    /// Latency degradation policy.
    pub degrade: DegradePolicyConfig,
    /// Latency probes and targets.
    pub latency: LatencyConfig,
    /// Session log.
    pub recording: RecordingConfig,
    /// Session permits.
    pub session: SessionConfig,
    /// Input adapters.
    pub inputs: InputConfig,
    /// Files.
    pub paths: PathsConfig,
    /// Case bundle signature policy.
    pub bundle_signature: BundleSignaturePolicyField,
    /// Scene limits.
    pub scene: SceneConfig,
}

/// Wrapper with a default for [`BundleSignaturePolicy`] (`required`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BundleSignaturePolicyField(pub BundleSignaturePolicy);

impl Default for BundleSignaturePolicyField {
    fn default() -> Self {
        Self(BundleSignaturePolicy::Required)
    }
}

impl RuntimeConfig {
    /// Parses and validates a TOML document.
    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        let config: RuntimeConfig =
            toml::from_str(text).map_err(|e| ConfigError::Parse(e.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    /// The configuration as TOML (for writing a template or logging what is in force).
    pub fn to_toml(&self) -> Result<String, ConfigError> {
        toml::to_string(self).map_err(|e| ConfigError::Parse(e.to_string()))
    }

    /// SHA-256 of the canonical JSON form of the configuration. Recorded in every session
    /// log (metric `runtime.config`) so that a replay can tell whether it runs with the same
    /// configuration.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        // A struct of plain values always serialises; an error would only come from a map
        // with non-string keys, which this type does not have.
        let json = serde_json::to_vec(self).unwrap_or_default();
        hex::encode(Sha256::digest(&json))
    }

    /// Ticks per `scene_state` frame are not required to be an integer; this returns the
    /// tick period of `ms` milliseconds, rounded up, at least 1.
    #[must_use]
    pub fn ms_to_ticks(&self, ms: u32) -> u64 {
        let rate = u64::from(self.rates.tick_rate_hz.max(1));
        (u64::from(ms) * rate).div_ceil(1000).max(1)
    }

    /// Checks every range and the relations between sections.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let r = &self.rates;
        if !(1..=1000).contains(&r.tick_rate_hz) {
            return Err(invalid("rates.tick_rate_hz", "must be in [1, 1000]"));
        }
        if r.frame_rate_hz == 0 || r.frame_rate_hz > r.tick_rate_hz {
            return Err(invalid(
                "rates.frame_rate_hz",
                "must be in [1, rates.tick_rate_hz]",
            ));
        }
        let s = &self.sim;
        let positive = |v: f32| v.is_finite() && v > 0.0;
        if !s.damping_per_s.is_finite() || s.damping_per_s < 0.0 {
            return Err(invalid("sim.damping_per_s", "must be finite and >= 0"));
        }
        if !positive(s.grab_radius_m) || s.grab_radius_m > 0.1 {
            return Err(invalid("sim.grab_radius_m", "must be in (0, 0.1] m"));
        }
        if !s.grab_compliance.is_finite() || s.grab_compliance < 0.0 {
            return Err(invalid("sim.grab_compliance", "must be finite and >= 0"));
        }
        if !s.stretch_limit.is_finite() || s.stretch_limit <= 1.0 {
            return Err(invalid("sim.stretch_limit", "must be finite and > 1"));
        }
        if s.gravity.iter().any(|g| !g.is_finite()) {
            return Err(invalid("sim.gravity", "must be finite"));
        }
        if !s.perforation_epsilon_m.is_finite() || s.perforation_epsilon_m < 0.0 {
            return Err(invalid(
                "sim.perforation_epsilon_m",
                "must be finite and >= 0",
            ));
        }
        self.gesture
            .validate()
            .map_err(|e| invalid("gesture", e.to_string()))?;
        if self.gesture.interaction.tick_rate_hz != r.tick_rate_hz {
            return Err(invalid(
                "gesture.interaction.tick_rate_hz",
                "must equal rates.tick_rate_hz",
            ));
        }
        let d = &self.degrade;
        if d.min_change_interval_ms == 0 {
            return Err(invalid("degrade.min_change_interval_ms", "must be > 0"));
        }
        if d.recovery_tick_p95_below_us > d.tick_compute_p95_limit_us {
            return Err(invalid(
                "degrade.recovery_tick_p95_below_us",
                "must not exceed degrade.tick_compute_p95_limit_us",
            ));
        }
        let l = &self.latency;
        l.targets()
            .validate()
            .map_err(|e| invalid("latency", e.to_string()))?;
        if !(100..=60_000).contains(&l.report_window_ms) {
            return Err(invalid(
                "latency.report_window_ms",
                "must be in [100, 60000]",
            ));
        }
        if !(1..=100_000).contains(&l.policy_window_ticks) {
            return Err(invalid(
                "latency.policy_window_ticks",
                "must be in [1, 100000]",
            ));
        }
        if !(1..=1000).contains(&l.window_slots) {
            return Err(invalid("latency.window_slots", "must be in [1, 1000]"));
        }
        let rec = &self.recording;
        if rec.state_hash_every_ticks == 0 {
            return Err(invalid("recording.state_hash_every_ticks", "must be > 0"));
        }
        if rec.sync_interval_ms == 0 || rec.flush_interval_ms == 0 {
            return Err(invalid(
                "recording",
                "flush_interval_ms and sync_interval_ms must be > 0",
            ));
        }
        if rec.undo_depth > 1024 {
            return Err(invalid("recording.undo_depth", "must be at most 1024"));
        }
        if self.session.dev_authorized_users.len() > 16 {
            return Err(invalid(
                "session.dev_authorized_users",
                "at most 16 users (contract limit)",
            ));
        }
        let i = &self.inputs;
        if i.peripheral_timeout_ms == 0 || i.max_hand_frames_per_tick == 0 {
            return Err(invalid(
                "inputs",
                "peripheral_timeout_ms and max_hand_frames_per_tick must be > 0",
            ));
        }
        if i.max_commands_per_tick == 0 {
            return Err(invalid("inputs.max_commands_per_tick", "must be > 0"));
        }
        let sc = &self.scene;
        if !positive(sc.scale_min) || !positive(sc.scale_max) || sc.scale_min > sc.scale_max {
            return Err(invalid(
                "scene",
                "scale_min and scale_max must be positive with scale_min <= scale_max",
            ));
        }
        if sc.scale_max > 1000.0 {
            return Err(invalid(
                "scene.scale_max",
                "must be at most 1000 (contract)",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_validate_and_round_trip_through_toml() {
        let config = RuntimeConfig::default();
        config.validate().unwrap();
        let text = config.to_toml().unwrap();
        let back = RuntimeConfig::from_toml(&text).unwrap();
        assert_eq!(back, config);
        assert_eq!(back.fingerprint(), config.fingerprint());
    }

    #[test]
    fn partial_documents_take_defaults_and_unknown_fields_are_rejected() {
        let config = RuntimeConfig::from_toml("[rates]\nframe_rate_hz = 30\n").unwrap();
        assert_eq!(config.rates.frame_rate_hz, 30);
        assert_eq!(config.rates.tick_rate_hz, 120);
        assert!(matches!(
            RuntimeConfig::from_toml("[rates]\nframe_rate = 30\n"),
            Err(ConfigError::Parse(_))
        ));
        assert!(matches!(
            RuntimeConfig::from_toml("bundle_signature = \"maybe\"\n"),
            Err(ConfigError::Parse(_))
        ));
        let dev = RuntimeConfig::from_toml("bundle_signature = \"allow_unsigned\"\n").unwrap();
        assert_eq!(dev.bundle_signature.0, BundleSignaturePolicy::AllowUnsigned);
    }

    #[test]
    fn ranges_are_checked_with_the_field_name() {
        let cases = [
            ("[rates]\ntick_rate_hz = 0\n", "rates.tick_rate_hz"),
            ("[rates]\nframe_rate_hz = 500\n", "rates.frame_rate_hz"),
            ("[sim]\ngrab_radius_m = -1.0\n", "sim.grab_radius_m"),
            (
                "[recording]\nstate_hash_every_ticks = 0\n",
                "recording.state_hash_every_ticks",
            ),
            ("[scene]\nscale_min = 5.0\nscale_max = 1.0\n", "scene"),
            (
                "[rates]\ntick_rate_hz = 240\n",
                "gesture.interaction.tick_rate_hz",
            ),
        ];
        for (text, field) in cases {
            match RuntimeConfig::from_toml(text) {
                Err(ConfigError::Invalid { field: f, .. }) => assert_eq!(f, field, "{text}"),
                other => panic!("{text}: unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn fingerprint_changes_with_any_field() {
        let a = RuntimeConfig::default();
        let mut b = a.clone();
        b.sim.grab_radius_m = 0.005;
        assert_ne!(a.fingerprint(), b.fingerprint());
    }
}
