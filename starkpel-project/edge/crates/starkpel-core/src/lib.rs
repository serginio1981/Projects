//! Shared types of the STARKPEL edge: contract DTOs, identifiers, time, math and verification
//! primitives.
//!
//! Research prototype. Not a medical device. Do not use for clinical decisions.
//!
//! Every other edge crate depends on this one. The DTOs mirror `contracts/jsonschema/` member
//! by member; see the crate README for the module-to-contract table and for what is validated
//! by serde, by [`Validate`] and only by the JSON Schemas.

#[macro_use]
mod macros;

pub mod command;
pub mod common;
pub mod crypto;
pub mod error;
pub mod gesture_event;
pub mod hand;
pub mod ids;
pub mod input_script;
pub mod manifest;
pub mod math;
pub mod mqtt;
pub mod peripheral;
pub mod serde_util;
pub mod session_log;
pub mod strict_json;
pub mod synth_hand;
pub mod time;
pub mod ws;

pub use error::{ContractError, Validate, MAX_SAFE_INTEGER};

/// Why [`decode`] did not accept a document.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// The bytes are not strict JSON, or do not have the shape of the requested type (wrong
    /// types, missing or unknown members, values outside an enumeration).
    #[error(transparent)]
    Json(#[from] strict_json::StrictJsonError),
    /// The document has the right shape but breaks a rule of its contract (ranges, lengths,
    /// rules between members).
    #[error(transparent)]
    Contract(#[from] ContractError),
}

/// Decodes a contract document the way every receiver must: strict JSON (UTF-8 without BOM,
/// no duplicate keys, no `NaN`/`Infinity`), then the typed shape (with the JSON types of the
/// contract, see [`strict_json::check_types`]), then [`Validate`].
///
/// A value returned by this function conforms to its contract as far as this crate checks
/// it; the README lists what only the JSON Schemas check.
pub fn decode<T>(bytes: &[u8]) -> Result<T, DecodeError>
where
    T: serde::de::DeserializeOwned + serde::Serialize + Validate,
{
    let value: T = strict_json::from_slice(bytes)?;
    value.validate()?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peripheral::PeripheralInputs;

    #[test]
    fn decode_applies_the_three_layers() {
        let good = br#"{"connected":true,"clutch_pressed":false,"stop_asserted":false,"aux_pressed":true}"#;
        let inputs: PeripheralInputs = decode(good).unwrap();
        assert!(inputs.aux_pressed);
        // Strict JSON: a duplicate key is refused although serde_json alone would take it.
        let duplicate = br#"{"connected":true,"connected":true,"clutch_pressed":false,"stop_asserted":false,"aux_pressed":true}"#;
        assert!(matches!(
            decode::<PeripheralInputs>(duplicate),
            Err(DecodeError::Json(
                strict_json::StrictJsonError::DuplicateKey { .. }
            ))
        ));
        // Shape: an unknown member.
        let unknown = br#"{"connected":true,"clutch_pressed":false,"stop_asserted":false,"aux_pressed":true,"x":1}"#;
        assert!(matches!(
            decode::<PeripheralInputs>(unknown),
            Err(DecodeError::Json(_))
        ));
        // Rules between members: the fail-safe rule.
        let unsafe_state = br#"{"connected":false,"clutch_pressed":true,"stop_asserted":false,"aux_pressed":false}"#;
        assert!(matches!(
            decode::<PeripheralInputs>(unsafe_state),
            Err(DecodeError::Contract(_))
        ));
    }
}
