//! Serde helpers that make the DTOs as strict as the schemas about `null` and absence.
//!
//! With plain `Option<T>` serde accepts both a missing member and `null`. The contracts
//! distinguish two cases, and each gets its own helper:
//!
//! - **required, nullable** (`"required"` + `anyOf [null, T]`): use
//!   `#[serde(deserialize_with = "nullable")]`. A missing member is an error; `null` is `None`.
//!   The member is always serialized (`null` when `None`).
//! - **optional, never null** (not in `"required"`, type `T`): use
//!   `#[serde(default, deserialize_with = "optional", skip_serializing_if = "Option::is_none")]`.
//!   A missing member is `None`; `null` is an error.
//! - **optional and nullable** (not in `"required"`, `anyOf [null, T]`): use
//!   `Option<Option<T>>` with [`optional_nullable`], which keeps the three states apart.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Required member that may be `null`.
pub fn nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

/// Optional member that may not be `null`.
pub fn optional<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Optional member that may also be `null`: absent is `None`, `null` is `Some(None)`.
///
/// Use with `#[serde(default, deserialize_with = "optional_nullable",
/// skip_serializing_if = "Option::is_none")]`.
pub fn optional_nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// An integer member whose only valid value is `N` (`const` in a schema), such as
/// `bundle_format`, `ticket_format` or `protocol_version`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ConstU32<const N: u32>;

impl<const N: u32> ConstU32<N> {
    /// The only value this member may have.
    pub const VALUE: u32 = N;
}

impl<const N: u32> Serialize for ConstU32<N> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(N)
    }
}

impl<'de, const N: u32> Deserialize<'de> for ConstU32<N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = u64::deserialize(deserializer)?;
        if value == u64::from(N) {
            Ok(Self)
        } else {
            Err(serde::de::Error::custom(format_args!(
                "expected the constant {N}, found {value}"
            )))
        }
    }
}

/// A boolean member whose only valid value is `B` (`const` in a schema), such as
/// `material.validated` = `false` or `performed_on_premises` = `true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ConstBool<const B: bool>;

impl<const B: bool> ConstBool<B> {
    /// The only value this member may have.
    pub const VALUE: bool = B;
}

impl<const B: bool> Serialize for ConstBool<B> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(B)
    }
}

impl<'de, const B: bool> Deserialize<'de> for ConstBool<B> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = bool::deserialize(deserializer)?;
        if value == B {
            Ok(Self)
        } else {
            Err(serde::de::Error::custom(format_args!(
                "expected the constant {B}, found {value}"
            )))
        }
    }
}

/// An object without members (`{}`), closed: any member is an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Sample {
        #[serde(deserialize_with = "nullable")]
        required_nullable: Option<u32>,
        #[serde(default, deserialize_with = "optional", skip_serializing_if = "Option::is_none")]
        optional_non_null: Option<u32>,
        format: ConstU32<1>,
        validated: ConstBool<false>,
        params: Empty,
    }

    fn parse(text: &str) -> Result<Sample, serde_json::Error> {
        serde_json::from_str(text)
    }

    #[test]
    fn null_and_absence_are_distinguished() {
        let base = r#""format":1,"validated":false,"params":{}"#;
        let s = parse(&format!(r#"{{"required_nullable":null,{base}}}"#)).unwrap();
        assert_eq!(s.required_nullable, None);
        assert_eq!(s.optional_non_null, None);
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"required_nullable":null,"format":1,"validated":false,"params":{}}"#
        );
        let s = parse(&format!(r#"{{"required_nullable":3,"optional_non_null":4,{base}}}"#)).unwrap();
        assert_eq!((s.required_nullable, s.optional_non_null), (Some(3), Some(4)));
        // Missing required-nullable member.
        assert!(parse(&format!("{{{base}}}")).is_err());
        // Null in an optional member.
        assert!(parse(&format!(r#"{{"required_nullable":1,"optional_non_null":null,{base}}}"#)).is_err());
    }

    #[test]
    fn optional_nullable_keeps_three_states() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Three {
            #[serde(
                default,
                deserialize_with = "optional_nullable",
                skip_serializing_if = "Option::is_none"
            )]
            hash: Option<Option<u32>>,
        }
        for (text, expected) in [
            ("{}", None),
            (r#"{"hash":null}"#, Some(None)),
            (r#"{"hash":7}"#, Some(Some(7))),
        ] {
            let parsed: Three = serde_json::from_str(text).unwrap();
            assert_eq!(parsed.hash, expected);
            assert_eq!(serde_json::to_string(&parsed).unwrap(), text);
        }
    }

    #[test]
    fn constants_reject_other_values() {
        let doc = |format: &str, validated: &str, params: &str| {
            format!(r#"{{"required_nullable":null,"format":{format},"validated":{validated},"params":{params}}}"#)
        };
        assert!(parse(&doc("1", "false", "{}")).is_ok());
        assert!(parse(&doc("2", "false", "{}")).is_err());
        assert!(parse(&doc("\"1\"", "false", "{}")).is_err());
        assert!(parse(&doc("1", "true", "{}")).is_err());
        assert!(parse(&doc("1", "false", r#"{"x":1}"#)).is_err());
        assert!(parse(&doc("1", "false", "null")).is_err());
    }
}
