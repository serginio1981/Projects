//! Configuration of the whole crate and its validation.
//!
//! Every default value is a provisional design value to be calibrated with users (hypothesis
//! H3). The README lists them in one table.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::features::FeatureParams;
use crate::filter::OneEuroParams;
use crate::interaction::InteractionConfig;
use crate::recognizer::RecognizerConfig;
use crate::tracking::TrackingConfig;

/// A configuration value that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid configuration `{field}`: {reason}")]
pub struct ConfigError {
    /// Path of the offending member, for example `filter.beta`.
    pub field: &'static str,
    /// What is wrong with it.
    pub reason: &'static str,
}

/// Fails with `field` and `reason` unless `ok`.
pub(crate) fn ensure(
    ok: bool,
    field: &'static str,
    reason: &'static str,
) -> Result<(), ConfigError> {
    if ok {
        Ok(())
    } else {
        Err(ConfigError { field, reason })
    }
}

/// `value` is finite and inside `[min, max]`.
pub(crate) fn in_range(value: f64, min: f64, max: f64) -> bool {
    value.is_finite() && value >= min && value <= max
}

/// Complete configuration of an [`crate::InteractionEngine`].
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GestureConfig {
    /// 1€ filter applied to every joint.
    pub filter: OneEuroParams,
    /// Confidence gate, plausibility checks and lost/recovered tracking.
    pub tracking: TrackingConfig,
    /// Parameters of the continuous features (strengths).
    pub features: FeatureParams,
    /// Thresholds with hysteresis and dwell times of the recognizers.
    pub recognizers: RecognizerConfig,
    /// Interaction machine: pedal timing, motion scaling, snapping, stroke geometry, metrics.
    pub interaction: InteractionConfig,
}

impl GestureConfig {
    /// Checks every member and the relations between them.
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.filter.validate()?;
        self.tracking.validate()?;
        self.features.validate()?;
        self.recognizers.validate()?;
        self.interaction.validate()?;
        // The pinch strength is 0 at the release threshold of the pinch recognizer: both
        // values must describe the same aperture.
        ensure(
            self.features.pinch_open_rel <= self.recognizers.pinch_exit_rel,
            "features.pinch_open_rel",
            "must not exceed recognizers.pinch_exit_rel",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        assert_eq!(GestureConfig::default().validate(), Ok(()));
    }

    #[test]
    fn errors_name_the_member() {
        let mut config = GestureConfig::default();
        config.filter.beta = f64::NAN;
        assert_eq!(config.validate().unwrap_err().field, "filter.beta");
        let mut config = GestureConfig::default();
        config.features.pinch_open_rel = config.recognizers.pinch_exit_rel + 0.1;
        assert_eq!(
            config.validate().unwrap_err().field,
            "features.pinch_open_rel"
        );
    }

    #[test]
    fn serde_round_trip_and_partial_documents() {
        let config = GestureConfig::default();
        let text = serde_json::to_string(&config).unwrap();
        let back: GestureConfig = serde_json::from_str(&text).unwrap();
        assert_eq!(back, config);
        // A partial document keeps the defaults of the members it does not name.
        let partial: GestureConfig = serde_json::from_str(
            r#"{"filter":{"min_cutoff_hz":2.0,"beta":10.0,"d_cutoff_hz":1.0}}"#,
        )
        .unwrap();
        assert_eq!(partial.filter.min_cutoff_hz, 2.0);
        assert_eq!(partial.tracking, TrackingConfig::default());
        assert!(serde_json::from_str::<GestureConfig>(r#"{"unknown":1}"#).is_err());
    }
}
