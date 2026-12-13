//! Validated identifier types.
//!
//! Every identifier is checked when it is built or deserialized, so a value of one of these
//! types always satisfies the pattern of its contract (`common.schema.json`):
//!
//! | Type | Contract definition | Form |
//! |---|---|---|
//! | [`TenantId`], [`DeviceId`] | `common.topic_id` | `[A-Za-z0-9][A-Za-z0-9_-]{0,63}`: safe as an MQTT topic level |
//! | [`CaseId`], [`SessionId`], [`TicketId`], [`CanonicalUuid`] | `common.uuid` | canonical lower-case UUID |
//! | [`UserId`] | `common.user_id` | opaque, `[A-Za-z0-9][A-Za-z0-9._:\|-]{0,127}` |
//! | [`KeyId`] | `common.key_id` | `[A-Za-z0-9][A-Za-z0-9._:-]{0,63}` |
//! | [`Slug`] | `common.slug` | `[a-z0-9][a-z0-9_.-]{0,63}` |
//! | [`Semver`] | `common.semver` | Semantic Versioning 2.0.0, at most 64 characters |
//! | [`TargetTriple`] | `target` members | `[a-z0-9_]+(-[a-z0-9_.]+){1,4}`, at most 64 characters |

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::error::check;

/// An identifier that does not match the pattern of its contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("invalid {what}: {rule}")]
pub struct IdError {
    /// Which kind of identifier was being built.
    pub what: &'static str,
    /// The rule it must follow.
    pub rule: &'static str,
}

macro_rules! string_id {
    ($(#[$meta:meta])* $name:ident, $what:literal, $rule:literal, $check:expr) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// Validates and wraps `value`.
            pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
                let value = value.into();
                let check: fn(&str) -> bool = $check;
                if check(&value) {
                    Ok(Self(value))
                } else {
                    Err(IdError { what: $what, rule: $rule })
                }
            }

            /// The identifier as text.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = IdError;
            fn try_from(value: String) -> Result<Self, IdError> {
                Self::new(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> String {
                value.0
            }
        }

        impl FromStr for $name {
            type Err = IdError;
            fn from_str(s: &str) -> Result<Self, IdError> {
                Self::new(s)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
    };
}

fn is_topic_id(s: &str) -> bool {
    check::pattern(
        s,
        |b| b.is_ascii_alphanumeric(),
        |b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'),
        63,
    )
}

string_id!(
    /// Tenant (hospital) identifier. It is a level of every MQTT topic of the tenant, so it can
    /// never contain `/`, `+`, `#`, spaces or be empty.
    TenantId,
    "tenant id",
    "1 to 64 characters of [A-Za-z0-9_-], starting with a letter or digit",
    is_topic_id
);

string_id!(
    /// Device (table) identifier; also an MQTT topic level and the MQTT client identifier.
    DeviceId,
    "device id",
    "1 to 64 characters of [A-Za-z0-9_-], starting with a letter or digit",
    is_topic_id
);

string_id!(
    /// Opaque user identifier. Never a name or an e-mail address (no `@`).
    UserId,
    "user id",
    "1 to 128 characters of [A-Za-z0-9._:|-], starting with a letter or digit",
    |s| check::pattern(
        s,
        |b| b.is_ascii_alphanumeric(),
        |b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'|' | b'-'),
        127,
    )
);

string_id!(
    /// Identifier of a signing key in the trust store.
    KeyId,
    "key id",
    "1 to 64 characters of [A-Za-z0-9._:-], starting with a letter or digit",
    |s| check::pattern(
        s,
        |b| b.is_ascii_alphanumeric(),
        |b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'),
        63,
    )
);

string_id!(
    /// Lower-case machine identifier (`sim.script`, `aortic_annulus`…).
    Slug,
    "slug",
    "1 to 64 characters of [a-z0-9_.-], starting with a lower-case letter or digit",
    check::slug
);

fn is_target_triple(s: &str) -> bool {
    if s.len() > 64 {
        return false;
    }
    let mut parts = s.split('-');
    let head_ok = parts
        .next()
        .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| check::lower_or_digit(b) || b == b'_'));
    let mut tail = 0usize;
    let tail_ok = parts.all(|p| {
        tail += 1;
        !p.is_empty()
            && p.bytes()
                .all(|b| check::lower_or_digit(b) || matches!(b, b'_' | b'.'))
    });
    head_ok && tail_ok && (1..=4).contains(&tail)
}

string_id!(
    /// Compilation target triple (`x86_64-unknown-linux-gnu`).
    TargetTriple,
    "target triple",
    "two to five dash-separated parts of [a-z0-9_.], at most 64 characters",
    is_target_triple
);

fn is_canonical_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, &c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_digit() || (b'a'..=b'f').contains(&c),
        })
}

macro_rules! uuid_id {
    ($(#[$meta:meta])* $name:ident, $what:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(uuid::Uuid);

        impl $name {
            /// Parses the canonical form: 36 characters, lower-case hexadecimal, hyphenated.
            /// Upper case, braces and the `urn:uuid:` prefix are rejected, as in the contracts.
            pub fn parse(text: &str) -> Result<Self, IdError> {
                const ERR: IdError = IdError {
                    what: $what,
                    rule: "canonical lower-case UUID (8-4-4-4-12 hexadecimal digits)",
                };
                if !is_canonical_uuid(text) {
                    return Err(ERR);
                }
                uuid::Uuid::try_parse(text).map(Self).map_err(|_| ERR)
            }

            /// A new random (version 4) identifier.
            #[must_use]
            pub fn random() -> Self {
                Self(uuid::Uuid::new_v4())
            }

            /// Wraps a UUID value.
            #[must_use]
            pub const fn from_uuid(value: uuid::Uuid) -> Self {
                Self(value)
            }

            /// The UUID value.
            #[must_use]
            pub const fn as_uuid(&self) -> uuid::Uuid {
                self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = IdError;
            fn try_from(value: String) -> Result<Self, IdError> {
                Self::parse(&value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> String {
                value.to_string()
            }
        }

        impl FromStr for $name {
            type Err = IdError;
            fn from_str(s: &str) -> Result<Self, IdError> {
                Self::parse(s)
            }
        }

        impl fmt::Display for $name {
            /// Canonical lower-case hyphenated form.
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0.as_hyphenated())
            }
        }
    };
}

uuid_id!(
    /// Identifier of a case (all its versions share it).
    CaseId,
    "case id"
);
uuid_id!(
    /// Identifier of a rehearsal session (one session log file).
    SessionId,
    "session id"
);
uuid_id!(
    /// Identifier of a rehearsal ticket.
    TicketId,
    "ticket id"
);
uuid_id!(
    /// Any other UUID of the contracts (`boot_id`, `cmd_id`, `event_id`, `release_id`…).
    CanonicalUuid,
    "uuid"
);

/// A Semantic Versioning 2.0.0 version string (`common.semver`).
///
/// Equality is textual (two versions that differ only in build metadata are different values);
/// use [`Semver::precedence`] to compare versions the way an update decision needs.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Semver {
    text: String,
    core: [u64; 3],
    /// Byte range of the pre-release part inside `text` (empty when there is none).
    pre: (usize, usize),
}

const SEMVER_ERR: IdError = IdError {
    what: "version",
    rule: "MAJOR.MINOR.PATCH[-prerelease][+build] (Semantic Versioning), at most 64 characters",
};

fn is_numeric_identifier(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'))
}

fn is_dotted_identifiers(s: &str) -> bool {
    s.split('.')
        .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

impl Semver {
    /// Parses and validates a version string.
    ///
    /// As in the contract pattern, numeric pre-release identifiers may have leading zeros
    /// (the pattern is slightly more permissive than the Semantic Versioning grammar there).
    pub fn parse(text: &str) -> Result<Self, IdError> {
        if text.len() > 64 || !text.is_ascii() {
            return Err(SEMVER_ERR);
        }
        let (rest, build) = match text.split_once('+') {
            Some((rest, build)) => (rest, Some(build)),
            None => (text, None),
        };
        if build.is_some_and(|b| !is_dotted_identifiers(b)) {
            return Err(SEMVER_ERR);
        }
        let (core_text, pre) = match rest.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (rest, None),
        };
        if pre.is_some_and(|p| !is_dotted_identifiers(p)) {
            return Err(SEMVER_ERR);
        }
        let mut core = [0u64; 3];
        let mut parts = core_text.split('.');
        for slot in &mut core {
            let part = parts
                .next()
                .filter(|p| is_numeric_identifier(p))
                .ok_or(SEMVER_ERR)?;
            // The contract pattern does not bound the digits of a core number (only the 64
            // characters of the whole version), so a number above `u64` is a valid version:
            // `core()` saturates and `precedence` compares the digits.
            *slot = part.parse().unwrap_or(u64::MAX);
        }
        if parts.next().is_some() {
            return Err(SEMVER_ERR);
        }
        let pre = match pre {
            Some(p) => (core_text.len() + 1, core_text.len() + 1 + p.len()),
            None => (0, 0),
        };
        Ok(Self {
            text: text.to_owned(),
            core,
            pre,
        })
    }

    /// The version as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// `[major, minor, patch]`. A number that does not fit in `u64` (the contract allows it)
    /// is given as `u64::MAX`; [`Semver::precedence`] compares the exact numbers.
    #[must_use]
    pub fn core(&self) -> [u64; 3] {
        self.core
    }

    /// The three core numbers as written (decimal digits without leading zeros).
    fn core_digits(&self) -> impl Iterator<Item = &str> {
        let end = self.text.find(['-', '+']).unwrap_or(self.text.len());
        self.text[..end].split('.')
    }

    /// The pre-release part (without the leading `-`), if any.
    #[must_use]
    pub fn pre_release(&self) -> Option<&str> {
        (self.pre.1 > self.pre.0).then(|| &self.text[self.pre.0..self.pre.1])
    }

    /// Compares two versions with the precedence rules of Semantic Versioning 2.0.0
    /// (build metadata is ignored; a pre-release precedes its release).
    #[must_use]
    pub fn precedence(&self, other: &Semver) -> Ordering {
        // Core numbers have no leading zeros: more digits is a larger number, and with the
        // same number of digits the text order is the numeric order. No overflow.
        self.core_digits()
            .zip(other.core_digits())
            .map(|(a, b)| a.len().cmp(&b.len()).then_with(|| a.cmp(b)))
            .find(|ordering| *ordering != Ordering::Equal)
            .unwrap_or(Ordering::Equal)
            .then_with(|| match (self.pre_release(), other.pre_release()) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_pre_release(a, b),
            })
    }
}

fn compare_pre_release(a: &str, b: &str) -> Ordering {
    let mut left = a.split('.');
    let mut right = b.split('.');
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            // A larger set of fields has higher precedence when all preceding ones are equal.
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let x_num = x.bytes().all(|c| c.is_ascii_digit());
                let y_num = y.bytes().all(|c| c.is_ascii_digit());
                let ord = match (x_num, y_num) {
                    (true, true) => {
                        // Numeric comparison without overflow: strip leading zeros, then
                        // compare by length and text.
                        let x = x.trim_start_matches('0');
                        let y = y.trim_start_matches('0');
                        x.len().cmp(&y.len()).then_with(|| x.cmp(y))
                    }
                    // Numeric identifiers always have lower precedence than alphanumeric ones.
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (false, false) => x.cmp(y),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

impl TryFrom<String> for Semver {
    type Error = IdError;
    fn try_from(value: String) -> Result<Self, IdError> {
        Self::parse(&value)
    }
}

impl From<Semver> for String {
    fn from(value: Semver) -> String {
        value.text
    }
}

impl FromStr for Semver {
    type Err = IdError;
    fn from_str(s: &str) -> Result<Self, IdError> {
        Self::parse(s)
    }
}

impl fmt::Display for Semver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Strings no identifier of any kind may accept.
    const HOSTILE: &[&str] = &[
        "",
        " ",
        "a/b",
        "a+b",
        "a#b",
        "+",
        "#",
        "/",
        "a b",
        "a\n",
        "\na",
        "a\0b",
        "tenant/../other",
        "ténant",
        "a\u{200b}b",
        "$SYS",
        "a\tb",
        "a\\b",
        "a\"b",
        "a,b",
        "a*b",
    ];

    #[test]
    fn topic_ids_accept_only_safe_characters() {
        for good in [
            "a",
            "A",
            "0",
            "demo-tenant",
            "table_0001",
            "T-1_x",
            &"a".repeat(64),
        ] {
            assert!(TenantId::new(good).is_ok(), "{good:?}");
            assert!(DeviceId::new(good).is_ok(), "{good:?}");
        }
        for bad in HOSTILE
            .iter()
            .copied()
            .chain(["-a", "_a", "a.b", "a:b", "a|b"])
        {
            assert!(TenantId::new(bad).is_err(), "{bad:?}");
            assert!(DeviceId::new(bad).is_err(), "{bad:?}");
        }
        assert!(TenantId::new("a".repeat(65)).is_err());
    }

    #[test]
    fn other_string_ids() {
        for bad in HOSTILE {
            assert!(UserId::new(*bad).is_err(), "{bad:?}");
            assert!(KeyId::new(*bad).is_err(), "{bad:?}");
            assert!(Slug::new(*bad).is_err(), "{bad:?}");
            assert!(TargetTriple::new(*bad).is_err(), "{bad:?}");
        }
        assert!(UserId::new("user-0001").is_ok());
        assert!(UserId::new("idp|a.b:c_d-e").is_ok());
        assert!(
            UserId::new("someone@example.org").is_err(),
            "an e-mail is not a user id"
        );
        assert!(UserId::new("a".repeat(128)).is_ok());
        assert!(UserId::new("a".repeat(129)).is_err());
        assert!(KeyId::new("test-vector-key-not-for-production").is_ok());
        assert!(KeyId::new("k|1").is_err());
        assert!(Slug::new("sim.script").is_ok());
        assert!(Slug::new("Sim").is_err());
        assert!(TargetTriple::new("x86_64-unknown-linux-gnu").is_ok());
        assert!(TargetTriple::new("wasm32-unknown-unknown").is_ok());
        // At most 64 characters.
        let longest = format!("{}-b", "a".repeat(62));
        assert_eq!(longest.len(), 64);
        assert!(TargetTriple::new(longest).is_ok());
        assert!(TargetTriple::new(format!("{}-b", "a".repeat(63))).is_err());
        assert!(TargetTriple::new("thumbv7em-none-eabihf").is_ok());
        assert!(
            TargetTriple::new("x86_64").is_err(),
            "needs at least two parts"
        );
        assert!(
            TargetTriple::new("a-b-c-d-e-f").is_err(),
            "at most five parts"
        );
        assert!(TargetTriple::new("a--b").is_err());
        assert!(
            TargetTriple::new("a.b-c").is_err(),
            "no dot in the first part"
        );
    }

    #[test]
    fn serde_goes_through_validation() {
        let id: TenantId = serde_json::from_str("\"demo-tenant\"").unwrap();
        assert_eq!(id.as_str(), "demo-tenant");
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"demo-tenant\"");
        assert!(serde_json::from_str::<TenantId>("\"a/b\"").is_err());
        assert!(serde_json::from_str::<TenantId>("7").is_err());
        assert!(
            serde_json::from_str::<CaseId>("\"0F8B6A52-7C1D-4E0A-B1B4-0C5A8F1D2E3F\"").is_err()
        );
    }

    #[test]
    fn uuids_must_be_canonical() {
        let text = "0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f";
        let id = CaseId::parse(text).unwrap();
        assert_eq!(id.to_string(), text);
        assert_eq!(serde_json::to_string(&id).unwrap(), format!("\"{text}\""));
        for bad in [
            "0F8B6A52-7C1D-4E0A-B1B4-0C5A8F1D2E3F",
            "0f8b6a527c1d4e0ab1b40c5a8f1d2e3f",
            "{0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f}",
            "urn:uuid:0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f",
            "0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3",
            "0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f\n",
            "0f8b6a52_7c1d_4e0a_b1b4_0c5a8f1d2e3f",
            "g f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f",
            "",
        ] {
            assert!(SessionId::parse(bad).is_err(), "{bad:?}");
            assert!(TicketId::parse(bad).is_err(), "{bad:?}");
            assert!(CanonicalUuid::parse(bad).is_err(), "{bad:?}");
        }
        // The pattern does not restrict version or variant bits.
        assert!(CanonicalUuid::parse("00000000-0000-0000-0000-000000000000").is_ok());
        let random = SessionId::random();
        assert_eq!(SessionId::parse(&random.to_string()).unwrap(), random);
    }

    #[test]
    fn semver_validation() {
        for good in [
            "0.1.0",
            "1.2.3",
            "10.20.30",
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-0.3.7",
            "1.0.0-x.7.z.92",
            "1.0.0+20130313144700",
            "1.0.0-beta+exp.sha.5114f85",
            "1.0.0-rc.1+build.5",
        ] {
            assert_eq!(Semver::parse(good).unwrap().as_str(), good);
        }
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.02.3",
            "1.2.03",
            "v1.2.3",
            "1.2.3-",
            "1.2.3+",
            "1.2.3-a..b",
            "1.2.3-a_b",
            "1.2.3 ",
            "1.2.3\n",
            "1.2.-3",
            "1.2.3+a+b",
            "١.2.3",
        ] {
            assert!(Semver::parse(bad).is_err(), "{bad:?}");
        }
        assert!(
            Semver::parse(&format!("1.0.0-{}", "a".repeat(58))).is_ok(),
            "64 characters"
        );
        assert!(
            Semver::parse(&format!("1.0.0-{}", "a".repeat(59))).is_err(),
            "65 characters"
        );
        let v = Semver::parse("1.2.3-rc.1+b7").unwrap();
        assert_eq!(v.core(), [1, 2, 3]);
        assert_eq!(v.pre_release(), Some("rc.1"));
        assert_eq!(Semver::parse("1.2.3+b7").unwrap().pre_release(), None);
    }

    #[test]
    fn semver_precedence_follows_the_specification_example() {
        // Ordering example of Semantic Versioning 2.0.0, item 11.
        let ordered = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1",
            "1.1.0",
            "2.0.0",
            "2.1.0",
            "2.1.1",
            "10.0.0",
        ];
        let versions: Vec<Semver> = ordered.iter().map(|t| Semver::parse(t).unwrap()).collect();
        for (i, a) in versions.iter().enumerate() {
            for (j, b) in versions.iter().enumerate() {
                assert_eq!(a.precedence(b), i.cmp(&j), "{a} vs {b}");
            }
        }
        let a = Semver::parse("1.0.0+build.1").unwrap();
        let b = Semver::parse("1.0.0+build.2").unwrap();
        assert_eq!(
            a.precedence(&b),
            Ordering::Equal,
            "build metadata is ignored"
        );
        assert_ne!(a, b, "but the values are different");
        // Numeric identifiers larger than u64 still compare numerically.
        let big = Semver::parse("1.0.0-99999999999999999999999").unwrap();
        let bigger = Semver::parse("1.0.0-100000000000000000000000").unwrap();
        assert_eq!(big.precedence(&bigger), Ordering::Less);
    }

    #[test]
    fn semver_core_numbers_are_not_limited_to_u64() {
        // The contract pattern bounds the whole text (64 characters), not each number.
        let ordered = [
            "9.0.0",
            "10.0.0",
            "18446744073709551615.0.0",
            "18446744073709551615.0.1",
            "18446744073709551615.2.0",
            "18446744073709551615.10.0",
            "18446744073709551616.0.0-rc.1",
            "18446744073709551616.0.0",
            "18446744073709551616.0.18446744073709551615",
            "18446744073709551616.0.18446744073709551616",
            "18446744073709551616.0.99999999999999999999",
            "18446744073709551616.0.100000000000000000000",
            "99999999999999999999.0.0",
            "100000000000000000000.0.0",
        ];
        let versions: Vec<Semver> = ordered
            .iter()
            .map(|text| Semver::parse(text).unwrap_or_else(|e| panic!("{text}: {e}")))
            .collect();
        for (i, a) in versions.iter().enumerate() {
            assert_eq!(a.as_str(), ordered[i]);
            for (j, b) in versions.iter().enumerate() {
                assert_eq!(a.precedence(b), i.cmp(&j), "{a} vs {b}");
            }
        }
        assert_eq!(
            Semver::parse("18446744073709551615.2.3").unwrap().core(),
            [u64::MAX, 2, 3]
        );
        assert_eq!(
            Semver::parse("18446744073709551616.2.3").unwrap().core(),
            [u64::MAX, 2, 3],
            "`core` saturates; `precedence` does not"
        );
        // Sixty digits fit in the 64 characters of the contract; a leading zero is still wrong.
        let sixty = "9".repeat(60);
        assert!(Semver::parse(&format!("{sixty}.0.0")).is_ok());
        assert!(
            Semver::parse(&format!("{sixty}9.0.0")).is_err(),
            "65 characters"
        );
        assert!(Semver::parse("018446744073709551616.0.0").is_err());
    }
}
