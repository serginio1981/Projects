//! Contract validation error and the [`Validate`] trait.
//!
//! Deserialization (serde) already rejects wrong types, unknown members of closed objects,
//! unknown enumeration values and malformed identifiers. Everything a JSON Schema expresses with
//! ranges, lengths or conditions between members is checked by [`Validate::validate`].

use thiserror::Error;

/// A value that deserialized correctly but breaks a rule of its contract.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("contract violation at `{path}`: {message}")]
pub struct ContractError {
    /// Dotted path of the offending member (`data.hands[0].confidence`); empty for the root.
    pub path: String,
    /// Human-readable rule that was broken.
    pub message: String,
}

impl ContractError {
    /// Creates an error for the member at `path`.
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }

    /// Returns the same error with `prefix` prepended to its path.
    #[must_use]
    pub fn at(mut self, prefix: &str) -> Self {
        self.path = if self.path.is_empty() {
            prefix.to_owned()
        } else if self.path.starts_with('[') {
            format!("{prefix}{}", self.path)
        } else {
            format!("{prefix}.{}", self.path)
        };
        self
    }
}

/// Checks the contract rules that the type system and serde cannot express.
pub trait Validate {
    /// Returns the first violated rule, if any.
    fn validate(&self) -> Result<(), ContractError>;
}

impl<T: Validate> Validate for Option<T> {
    fn validate(&self) -> Result<(), ContractError> {
        match self {
            Some(inner) => inner.validate(),
            None => Ok(()),
        }
    }
}

impl<T: Validate> Validate for Box<T> {
    fn validate(&self) -> Result<(), ContractError> {
        (**self).validate()
    }
}

/// Largest integer the contracts allow in JSON (2^53 - 1).
pub const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// Small helpers shared by the `validate` implementations of this crate.
pub(crate) mod check {
    use super::{ContractError, Validate, MAX_SAFE_INTEGER};

    pub(crate) type Res = Result<(), ContractError>;

    pub(crate) fn fail(path: &str, message: impl Into<String>) -> Res {
        Err(ContractError::new(path, message))
    }

    pub(crate) fn ensure(cond: bool, path: &str, message: &str) -> Res {
        if cond {
            Ok(())
        } else {
            fail(path, message)
        }
    }

    /// Validates a nested member and prefixes its path.
    pub(crate) fn nested<T: Validate + ?Sized>(path: &str, value: &T) -> Res {
        value.validate().map_err(|e| e.at(path))
    }

    /// Validates every element of a slice, prefixing `path[i]`.
    pub(crate) fn each<T: Validate>(path: &str, items: &[T]) -> Res {
        for (i, item) in items.iter().enumerate() {
            item.validate().map_err(|e| e.at(&format!("{path}[{i}]")))?;
        }
        Ok(())
    }

    pub(crate) fn u53(path: &str, v: u64) -> Res {
        ensure(v <= MAX_SAFE_INTEGER, path, "must be at most 2^53 - 1")
    }

    pub(crate) fn int_range(path: &str, v: u64, min: u64, max: u64) -> Res {
        if v < min || v > max {
            return fail(path, format!("must be in {min}..={max}"));
        }
        Ok(())
    }

    /// Inclusive range for a finite number.
    pub(crate) fn num_range(path: &str, v: f64, min: f64, max: f64) -> Res {
        if !v.is_finite() || v < min || v > max {
            return fail(path, format!("must be a finite number in [{min}, {max}]"));
        }
        Ok(())
    }

    /// Range with an exclusive lower bound: `min < v <= max`.
    pub(crate) fn num_range_excl_min(path: &str, v: f64, min: f64, max: f64) -> Res {
        if !v.is_finite() || v <= min || v > max {
            return fail(path, format!("must be a finite number in ({min}, {max}]"));
        }
        Ok(())
    }

    pub(crate) fn unit(path: &str, v: f64) -> Res {
        num_range(path, v, 0.0, 1.0)
    }

    /// `common.vec3`: three finite numbers in [-1e6, 1e6].
    pub(crate) fn vec3(path: &str, v: &[f32; 3]) -> Res {
        for c in v {
            if !c.is_finite() || c.abs() > 1.0e6 {
                return fail(path, "components must be finite and within [-1e6, 1e6]");
            }
        }
        Ok(())
    }

    /// `common.quaternion`: four numbers in [-1, 1] whose norm is not below 0.5. The schema
    /// cannot express the norm; the definition asks receivers to reject such a quaternion.
    pub(crate) fn quat(path: &str, q: &[f32; 4]) -> Res {
        for c in q {
            if !c.is_finite() || c.abs() > 1.0 {
                return fail(path, "components must be finite and within [-1, 1]");
            }
        }
        let norm_squared: f64 = q.iter().map(|c| f64::from(*c) * f64::from(*c)).sum();
        if norm_squared < 0.25 {
            return fail(path, "the norm must not be below 0.5");
        }
        Ok(())
    }

    /// String length in Unicode scalar values (JSON Schema `minLength` / `maxLength`).
    pub(crate) fn str_len(path: &str, s: &str, min: usize, max: usize) -> Res {
        let n = s.chars().count();
        if n < min || n > max {
            return fail(path, format!("length must be in {min}..={max} characters"));
        }
        Ok(())
    }

    pub(crate) fn opt_str_len(path: &str, s: &Option<String>, min: usize, max: usize) -> Res {
        match s {
            Some(s) => str_len(path, s, min, max),
            None => Ok(()),
        }
    }

    pub(crate) fn max_items(path: &str, len: usize, max: usize) -> Res {
        if len > max {
            return fail(path, format!("must have at most {max} items"));
        }
        Ok(())
    }

    pub(crate) fn min_items(path: &str, len: usize, min: usize) -> Res {
        if len < min {
            return fail(path, format!("must have at least {min} item(s)"));
        }
        Ok(())
    }

    /// JSON Schema `uniqueItems` for small lists of comparable values.
    pub(crate) fn unique<T: PartialEq>(path: &str, items: &[T]) -> Res {
        for (i, a) in items.iter().enumerate() {
            if items[..i].iter().any(|b| b == a) {
                return fail(path, "items must be unique");
            }
        }
        Ok(())
    }

    /// `first` for the first byte, `rest` for the following ones, at most `max_rest` of them.
    pub(crate) fn pattern(
        s: &str,
        first: fn(u8) -> bool,
        rest: fn(u8) -> bool,
        max_rest: usize,
    ) -> bool {
        let bytes = s.as_bytes();
        match bytes.split_first() {
            Some((&head, tail)) => {
                first(head) && tail.len() <= max_rest && tail.iter().all(|&b| rest(b))
            }
            None => false,
        }
    }

    pub(crate) fn lower_or_digit(b: u8) -> bool {
        b.is_ascii_lowercase() || b.is_ascii_digit()
    }

    /// `^[a-z][a-z0-9_]{0,N}$` used for extension member names and result codes.
    pub(crate) fn snake_name(s: &str, max_rest: usize) -> bool {
        pattern(
            s,
            |b| b.is_ascii_lowercase(),
            |b| lower_or_digit(b) || b == b'_',
            max_rest,
        )
    }

    /// `^[a-z0-9][a-z0-9_.-]{0,63}$` (`common.slug`, blob names).
    pub(crate) fn slug(s: &str) -> bool {
        pattern(
            s,
            lower_or_digit,
            |b| lower_or_digit(b) || matches!(b, b'_' | b'.' | b'-'),
            63,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::check;
    use super::ContractError;

    #[test]
    fn path_prefixing() {
        let e = ContractError::new("", "x").at("data");
        assert_eq!(e.path, "data");
        let e = ContractError::new("confidence", "x")
            .at("hands[0]")
            .at("data");
        assert_eq!(e.path, "data.hands[0].confidence");
        let e = ContractError::new("[2]", "x").at("joints");
        assert_eq!(e.path, "joints[2]");
    }

    #[test]
    fn string_length_counts_characters_not_bytes() {
        // Four characters, eight bytes.
        assert!(check::str_len("p", "éééé", 1, 4).is_ok());
        assert!(check::str_len("p", "ééééé", 1, 4).is_err());
        assert!(check::str_len("p", "", 1, 4).is_err());
        assert!(check::str_len("p", "", 0, 4).is_ok());
        assert!(check::str_len("p", "abcde", 0, 4).is_err());
    }

    #[test]
    fn numeric_helpers_reject_non_finite() {
        assert!(check::unit("p", f64::NAN).is_err());
        assert!(check::unit("p", 1.0).is_ok());
        assert!(check::unit("p", 1.000_001).is_err());
        assert!(check::vec3("p", &[0.0, f32::INFINITY, 0.0]).is_err());
        assert!(check::vec3("p", &[1.0e6, -1.0e6, 0.0]).is_ok());
        assert!(check::num_range_excl_min("p", 0.0, 0.0, 1.0).is_err());
        assert!(check::u53("p", (1 << 53) - 1).is_ok());
        assert!(check::u53("p", 1 << 53).is_err());
    }

    #[test]
    fn name_patterns() {
        assert!(check::snake_name("ok", 63));
        assert!(!check::snake_name("Ok", 63));
        assert!(!check::snake_name("", 63));
        assert!(!check::snake_name("a b", 63));
        assert!(check::slug("sim.script"));
        assert!(!check::slug(".hidden"));
        assert!(!check::slug(&"a".repeat(65)));
        assert!(check::slug(&"a".repeat(64)));
    }
}
