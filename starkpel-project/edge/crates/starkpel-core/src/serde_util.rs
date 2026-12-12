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

/// Members held in binary32 whose contract has a numeric range.
///
/// The contracts state a range on the number that is written. Narrowing it to binary32 and
/// checking afterwards would round `1000.000000001` onto 1000 and accept a document its JSON
/// Schema rejects. These helpers read the number as binary64, check the range of the contract
/// on it and only then narrow. Every bound used here is exact in binary32, so a number inside
/// the range stays inside it. `Validate` repeats the check on the stored value, which also
/// covers values built in code.
///
/// One difference with the schemas remains and is declared in the README: a positive number
/// below the smallest binary32 becomes 0 and is refused where the contract requires more than
/// zero.
pub mod narrow {
    use serde::de::Error;
    use serde::{Deserialize, Deserializer};

    use crate::hand::JOINT_COUNT;

    /// `common.vec3`: each component in [-1e6, 1e6].
    const COORDINATE: (f64, f64) = (-1.0e6, 1.0e6);
    /// `common.quaternion`: each component in [-1, 1].
    const QUATERNION: (f64, f64) = (-1.0, 1.0);

    /// Narrows `value` after checking `min <= value <= max` on the binary64 that was read
    /// (`min < value` when `exclusive_min`).
    fn checked<E: Error>(
        value: f64,
        (min, max): (f64, f64),
        exclusive_min: bool,
    ) -> Result<f32, E> {
        let above_min = if exclusive_min {
            value > min
        } else {
            value >= min
        };
        if !(above_min && value <= max) {
            let open = if exclusive_min { '(' } else { '[' };
            return Err(E::custom(format_args!(
                "{value} is outside {open}{min}, {max}]"
            )));
        }
        // Round to nearest; the bounds are exact in binary32, so the result is in range.
        let narrowed = value as f32;
        if exclusive_min && f64::from(narrowed) <= min {
            return Err(E::custom(format_args!(
                "{value} is too small for binary32: it would be read as {min}"
            )));
        }
        Ok(narrowed)
    }

    fn components<E: Error, const N: usize>(
        raw: [f64; N],
        range: (f64, f64),
    ) -> Result<[f32; N], E> {
        let mut out = [0.0f32; N];
        for (narrowed, component) in out.iter_mut().zip(raw) {
            *narrowed = checked(component, range, false)?;
        }
        Ok(out)
    }

    /// A `common.vec3` member.
    pub fn vec3<'de, D: Deserializer<'de>>(deserializer: D) -> Result<[f32; 3], D::Error> {
        components(<[f64; 3]>::deserialize(deserializer)?, COORDINATE)
    }

    /// A list of `common.vec3`.
    pub fn vec3_list<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<[f32; 3]>, D::Error> {
        Vec::<[f64; 3]>::deserialize(deserializer)?
            .into_iter()
            .map(|point| components(point, COORDINATE))
            .collect()
    }

    /// The joint positions of a hand: one `common.vec3` per joint.
    pub fn joints<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<[[f32; 3]; JOINT_COUNT], D::Error> {
        let raw = <[[f64; 3]; JOINT_COUNT]>::deserialize(deserializer)?;
        let mut out = [[0.0f32; 3]; JOINT_COUNT];
        for (narrowed, joint) in out.iter_mut().zip(raw) {
            *narrowed = components(joint, COORDINATE)?;
        }
        Ok(out)
    }

    /// A `common.quaternion` member.
    pub fn quaternion<'de, D: Deserializer<'de>>(deserializer: D) -> Result<[f32; 4], D::Error> {
        components(<[f64; 4]>::deserialize(deserializer)?, QUATERNION)
    }

    /// An optional `common.quaternion` member that may not be `null` (use with `default`).
    pub fn optional_quaternion<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<[f32; 4]>, D::Error> {
        quaternion(deserializer).map(Some)
    }

    /// A number in [0, 1].
    pub fn unit<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
        checked(f64::deserialize(deserializer)?, (0.0, 1.0), false)
    }

    /// An optional number in [0, 1] that may not be `null` (use with `default`).
    pub fn optional_unit<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<f32>, D::Error> {
        unit(deserializer).map(Some)
    }

    /// `common.transform.scale`: a number in (0, 1000].
    pub fn scale<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
        checked(f64::deserialize(deserializer)?, (0.0, 1000.0), true)
    }

    /// A radius in metres, in (0, 10].
    pub fn radius_m<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
        checked(f64::deserialize(deserializer)?, (0.0, 10.0), true)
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
        #[serde(
            default,
            deserialize_with = "optional",
            skip_serializing_if = "Option::is_none"
        )]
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
        let s = parse(&format!(
            r#"{{"required_nullable":3,"optional_non_null":4,{base}}}"#
        ))
        .unwrap();
        assert_eq!(
            (s.required_nullable, s.optional_non_null),
            (Some(3), Some(4))
        );
        // Missing required-nullable member.
        assert!(parse(&format!("{{{base}}}")).is_err());
        // Null in an optional member.
        assert!(parse(&format!(
            r#"{{"required_nullable":1,"optional_non_null":null,{base}}}"#
        ))
        .is_err());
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
    fn narrowed_members_check_the_range_before_rounding() {
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Narrow {
            #[serde(default, deserialize_with = "narrow::vec3")]
            p: [f32; 3],
            #[serde(default, deserialize_with = "narrow::vec3_list")]
            list: Vec<[f32; 3]>,
            #[serde(default, deserialize_with = "narrow::quaternion")]
            q: [f32; 4],
            #[serde(default, deserialize_with = "narrow::optional_quaternion")]
            oq: Option<[f32; 4]>,
            #[serde(default, deserialize_with = "narrow::unit")]
            u: f32,
            #[serde(default, deserialize_with = "narrow::optional_unit")]
            ou: Option<f32>,
            #[serde(default = "one", deserialize_with = "narrow::scale")]
            s: f32,
            #[serde(default = "one", deserialize_with = "narrow::radius_m")]
            r: f32,
        }
        fn one() -> f32 {
            1.0
        }
        let read = |text: &str| serde_json::from_str::<Narrow>(text);

        // On the bounds, and just inside them.
        let n = read(
            r#"{"p":[-1000000,1e6,0.1],"list":[[1,2,3],[-1e6,0,1e6]],"q":[-1,1,0,0.5],
                "oq":[0,0,0,1],"u":1,"ou":0,"s":1000,"r":10}"#,
        )
        .unwrap();
        assert_eq!(n.p, [-1.0e6, 1.0e6, 0.1]);
        assert_eq!(n.list, vec![[1.0, 2.0, 3.0], [-1.0e6, 0.0, 1.0e6]]);
        assert_eq!(
            (n.q, n.oq),
            ([-1.0, 1.0, 0.0, 0.5], Some([0.0, 0.0, 0.0, 1.0]))
        );
        assert_eq!((n.u, n.ou, n.s, n.r), (1.0, Some(0.0), 1000.0, 10.0));
        assert_eq!(read(r#"{"s":999.99999999999}"#).unwrap().s, 1000.0);
        assert_eq!(read(r#"{"u":0.99999999999}"#).unwrap().u, 1.0);
        assert_eq!(read("{}").unwrap().oq, None);

        // Binary32 rounds every one of these onto the bound; binary64 tells them apart.
        for text in [
            r#"{"p":[1000000.03,0,0]}"#,
            r#"{"p":[0,-1000000.00000001,0]}"#,
            r#"{"list":[[0,0,0],[0,0,1000000.000001]]}"#,
            r#"{"q":[1.00000003,0,0,0]}"#,
            r#"{"q":[0,0,0,-1.000000001]}"#,
            r#"{"oq":[0,1.0000000001,0,0]}"#,
            r#"{"u":1.000000001}"#,
            r#"{"u":-1e-50}"#,
            r#"{"ou":1.00000003}"#,
            r#"{"s":1000.000000001}"#,
            r#"{"s":0}"#,
            r#"{"s":-1e-300}"#,
            r#"{"r":10.000000001}"#,
            r#"{"r":0.0}"#,
        ] {
            let error = read(text).expect_err(text).to_string();
            assert!(error.contains("is outside"), "{text}: {error}");
        }
        // Optional members may not be null, like `optional`.
        assert!(read(r#"{"oq":null}"#).is_err());
        assert!(read(r#"{"ou":null}"#).is_err());
        // More than zero is required, and binary32 would hold zero.
        for text in [r#"{"s":1e-50}"#, r#"{"r":1e-46}"#] {
            let error = read(text).expect_err(text).to_string();
            assert!(error.contains("too small for binary32"), "{text}: {error}");
        }
        // The smallest binary32 above zero is still held.
        assert!(read(r#"{"s":1e-45}"#).unwrap().s > 0.0);
    }

    #[test]
    fn constants_reject_other_values() {
        let doc = |format: &str, validated: &str, params: &str| {
            format!(
                r#"{{"required_nullable":null,"format":{format},"validated":{validated},"params":{params}}}"#
            )
        };
        assert!(parse(&doc("1", "false", "{}")).is_ok());
        assert!(parse(&doc("2", "false", "{}")).is_err());
        assert!(parse(&doc("\"1\"", "false", "{}")).is_err());
        assert!(parse(&doc("1", "true", "{}")).is_err());
        assert!(parse(&doc("1", "false", r#"{"x":1}"#)).is_err());
        assert!(parse(&doc("1", "false", "null")).is_err());
    }
}
