//! Strict JSON as required by the contracts (`contracts/README.md`, section 2, rule 2).
//!
//! A document is strict JSON when it is valid UTF-8 **without BOM**, follows the RFC 8259
//! grammar (so no `NaN` / `Infinity`), and has **no duplicate keys** at any nesting level.
//! `serde_json` alone silently keeps the last duplicate, so every component that receives JSON
//! from outside (WebSocket text frames, MQTT payloads, signed payloads, session-log lines) must
//! go through [`parse`] or [`from_slice`].
//!
//! Numbers keep their literal text: the session-log verifier needs to tell `12` from `12.0`.
//! Everywhere else a number is read **by value**, as JSON Schema does: `12`, `12.0` and
//! `1.2e1` are the same integer (see [`Number::integer`] and [`deserialize_value`]).
//!
//! [`from_slice`] also closes the places where `serde` accepts more than the contracts do; see
//! [`check_types`].

use std::collections::HashSet;

use serde::de::DeserializeOwned;
use serde::Serialize;
use thiserror::Error;

/// Maximum nesting depth of arrays and objects accepted by [`parse`].
///
/// RFC 8259 sets no limit; this one protects the recursive parser and matches the default limit
/// of `serde_json`, which decodes the typed value afterwards.
pub const MAX_DEPTH: usize = 128;

/// Why a byte sequence is not strict JSON, or does not decode into the requested type.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StrictJsonError {
    /// The bytes are not valid UTF-8.
    #[error("not valid UTF-8")]
    InvalidUtf8,
    /// The text starts with a byte order mark.
    #[error("starts with a UTF-8 byte order mark")]
    Bom,
    /// The text does not follow the JSON grammar.
    #[error("JSON syntax error at byte {offset}: {what}")]
    Syntax {
        /// Byte offset of the error.
        offset: usize,
        /// What the parser expected or found.
        what: &'static str,
    },
    /// An object has the same key twice (compared after decoding escapes).
    #[error("duplicate key `{key}` in the object ending near byte {offset}")]
    DuplicateKey {
        /// Byte offset just after the duplicate key.
        offset: usize,
        /// The repeated key.
        key: String,
    },
    /// Arrays and objects are nested deeper than [`MAX_DEPTH`].
    #[error("nesting deeper than {MAX_DEPTH} levels at byte {offset}")]
    TooDeep {
        /// Byte offset where the limit was exceeded.
        offset: usize,
    },
    /// The document is strict JSON but does not match the requested type.
    #[error("does not match the expected structure: {0}")]
    Decode(String),
}

/// A JSON number, kept as the literal text that was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Number(String);

impl Number {
    /// The literal exactly as written in the document.
    #[must_use]
    pub fn literal(&self) -> &str {
        &self.0
    }

    /// True for a literal without fraction and without exponent (`12`, `-3`; not `12.0`, `1e1`).
    #[must_use]
    pub fn is_integer_literal(&self) -> bool {
        !self.0.bytes().any(|b| matches!(b, b'.' | b'e' | b'E'))
    }

    /// The value as `u64` when this is a non-negative integer literal that fits.
    ///
    /// `-0` is an integer literal of value zero and yields `Some(0)`, as in the reference
    /// verifier of the contracts.
    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        if !self.is_integer_literal() {
            return None;
        }
        match self.0.strip_prefix('-') {
            Some(rest) => (rest == "0").then_some(0),
            None => self.0.parse().ok(),
        }
    }

    /// The value as a finite `f64` (`None` when the literal overflows binary64).
    ///
    /// The conversion is the correctly rounded one of the standard library.
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        self.0.parse::<f64>().ok().filter(|v| v.is_finite())
    }

    /// The exact value when the number is an integer whose magnitude fits in `u64`, whatever
    /// its spelling: `12`, `12.0`, `1.2e1` and `120e-1` are all twelve, which is what JSON
    /// Schema means by `"type": "integer"`. The flag is true for a negative value; zero is
    /// never negative (`-0`, `-0.0`).
    ///
    /// The literal is evaluated in decimal, without going through floating point, so
    /// `9007199254740993.0` is that integer and not its binary64 neighbour.
    #[must_use]
    pub fn integer(&self) -> Option<(bool, u64)> {
        let (negative, unsigned) = match self.0.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, self.0.as_str()),
        };
        if self.is_integer_literal() {
            let magnitude = unsigned.parse::<u64>().ok()?;
            return Some((negative && magnitude != 0, magnitude));
        }
        let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
            Some((mantissa, exponent)) => (mantissa, Some(exponent)),
            None => (unsigned, None),
        };
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        // The significant digits, without leading zeros.
        let digits: Vec<u8> = whole
            .bytes()
            .chain(fraction.bytes())
            .skip_while(|digit| *digit == b'0')
            .collect();
        if digits.is_empty() {
            return Some((false, 0));
        }
        // An exponent too long for `i64` belongs to a value far outside `u64` or far below 1.
        let exponent = match exponent {
            Some(text) => text.parse::<i64>().ok()?,
            None => 0,
        };
        // The value is `kept x 10^shift`, with `kept` not ending in zero.
        let trailing_zeros = digits.iter().rev().take_while(|d| **d == b'0').count();
        let kept = digits.len() - trailing_zeros;
        let shift = exponent
            .checked_sub(i64::try_from(fraction.len()).ok()?)?
            .checked_add(i64::try_from(trailing_zeros).ok()?)?;
        // A negative shift leaves a fractional part; more than 20 digits do not fit in `u64`.
        if shift < 0 || i64::try_from(kept).ok()?.checked_add(shift)? > 20 {
            return None;
        }
        let mut magnitude = 0u64;
        for digit in digits.iter().take(kept) {
            magnitude = magnitude
                .checked_mul(10)?
                .checked_add(u64::from(digit - b'0'))?;
        }
        for _ in 0..shift {
            magnitude = magnitude.checked_mul(10)?;
        }
        Some((negative, magnitude))
    }

    /// The value as `u64` when the number is a non-negative integer by value (`12`, `12.0`,
    /// `1.2e1`, `-0`). Use [`Number::as_u64`] where the contract demands an integer literal.
    #[must_use]
    pub fn as_u64_value(&self) -> Option<u64> {
        match self.integer() {
            Some((false, magnitude)) => Some(magnitude),
            _ => None,
        }
    }

    /// True for a zero written with a minus sign (`-0`, `-0.0`, `-0e3`).
    ///
    /// Its value is the integer 0, and it is also how a binary32 or binary64 negative zero is
    /// written (`serde_json` writes `-0.0`); see [`deserialize_value`] for how the typed
    /// decoding serves both readings.
    #[must_use]
    pub fn is_negative_zero(&self) -> bool {
        self.0.starts_with('-') && matches!(self.integer(), Some((_, 0)))
    }

    /// The number as `serde_json` holds it: an integer when its value is one that fits in
    /// `u64` or `i64`, otherwise the nearest finite binary64. A negative zero is the binary64
    /// negative zero with [`NegativeZero::Float`] and the integer 0 with
    /// [`NegativeZero::Integer`].
    fn to_serde(&self, zero: NegativeZero) -> Result<serde_json::Number, StrictJsonError> {
        if zero == NegativeZero::Float && self.is_negative_zero() {
            if let Some(number) = serde_json::Number::from_f64(-0.0) {
                return Ok(number);
            }
        }
        let integer = match self.integer() {
            Some((false, magnitude)) => Some(serde_json::Number::from(magnitude)),
            Some((true, magnitude)) => 0i64
                .checked_sub_unsigned(magnitude)
                .map(serde_json::Number::from),
            None => None,
        };
        integer
            .or_else(|| self.as_f64().and_then(serde_json::Number::from_f64))
            .ok_or_else(|| {
                StrictJsonError::Decode(format!(
                    "the number {} is outside the range of binary64",
                    self.0
                ))
            })
    }
}

/// A parsed strict-JSON value. Object members keep document order.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `null`
    Null,
    /// `true` / `false`
    Bool(bool),
    /// A number, with its literal.
    Number(Number),
    /// A string, with escapes decoded.
    String(String),
    /// An array.
    Array(Vec<Value>),
    /// An object: members in document order, keys unique.
    Object(Vec<(String, Value)>),
}

impl Value {
    /// Member `key` when this is an object that has it.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(members) => members.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The string content when this is a string.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    /// The number when this is a number.
    #[must_use]
    pub fn as_number(&self) -> Option<&Number> {
        match self {
            Value::Number(n) => Some(n),
            _ => None,
        }
    }

    /// True when this is an object.
    #[must_use]
    pub fn is_object(&self) -> bool {
        matches!(self, Value::Object(_))
    }

    /// True when a number anywhere in the document is a negative zero
    /// ([`Number::is_negative_zero`]).
    fn has_negative_zero(&self) -> bool {
        match self {
            Value::Number(number) => number.is_negative_zero(),
            Value::Array(items) => items.iter().any(Value::has_negative_zero),
            Value::Object(members) => members.iter().any(|(_, member)| member.has_negative_zero()),
            Value::Null | Value::Bool(_) | Value::String(_) => false,
        }
    }

    /// The document as a `serde_json` value, with every number read by value
    /// ([`Number::to_serde`]). The nesting depth is bounded by [`MAX_DEPTH`].
    fn to_serde(&self, zero: NegativeZero) -> Result<serde_json::Value, StrictJsonError> {
        Ok(match self {
            Value::Null => serde_json::Value::Null,
            Value::Bool(flag) => serde_json::Value::Bool(*flag),
            Value::Number(number) => serde_json::Value::Number(number.to_serde(zero)?),
            Value::String(text) => serde_json::Value::String(text.clone()),
            Value::Array(items) => serde_json::Value::Array(
                items
                    .iter()
                    .map(|item| item.to_serde(zero))
                    .collect::<Result<_, _>>()?,
            ),
            Value::Object(members) => {
                let mut map = serde_json::Map::new();
                for (key, member) in members {
                    map.insert(key.clone(), member.to_serde(zero)?);
                }
                serde_json::Value::Object(map)
            }
        })
    }
}

/// How a negative zero of the document is handed to the typed decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NegativeZero {
    /// As the binary64 negative zero: a floating-point member keeps the sign.
    Float,
    /// As the integer 0: what it is for an integer member.
    Integer,
}

/// Parses `bytes` as strict JSON.
pub fn parse(bytes: &[u8]) -> Result<Value, StrictJsonError> {
    let text = std::str::from_utf8(bytes).map_err(|_| StrictJsonError::InvalidUtf8)?;
    if text.starts_with('\u{feff}') {
        return Err(StrictJsonError::Bom);
    }
    let mut p = Parser {
        src: text.as_bytes(),
        text,
        pos: 0,
    };
    p.skip_ws();
    let value = p.value(0)?;
    p.skip_ws();
    if p.pos != p.src.len() {
        return Err(p.err("unexpected data after the JSON value"));
    }
    Ok(value)
}

/// Typed decoding of a parsed document, with numbers read **by value**.
///
/// JSON Schema, the reference of the contracts, compares numbers by value: `12.0` and `1.2e1`
/// are the integer 12, and `-0` is the integer 0. `serde_json` reading text does not agree (it
/// refuses `12.0` for an integer member), so the typed decoding starts from the parsed
/// document instead of from the bytes:
///
/// - a number whose value is an integer that fits in `u64` or `i64` is given to the type as
///   that integer, however it was written;
/// - any other number is given as the correctly rounded binary64 of its literal;
/// - a number with no finite binary64 value (`1e999`) is an error.
///
/// **Negative zero.** `-0.0` is both the integer 0 (for JSON Schema) and the way a binary32
/// or binary64 negative zero is written, and the sign matters to whoever compares or hashes
/// bit patterns (a hand frame read back from a session log must be the frame that was
/// written). The document is therefore decoded with its negative zeros as binary64 negative
/// zeros, so floating-point members keep the sign. Only if the type refuses that reading
/// (an integer member written `-0` or `-0.0`) the document is decoded again with them as the
/// integer 0; in that second reading the floating-point members of the same document get a
/// positive zero.
///
/// Another consequence worth knowing: a member carried as untyped JSON holds `2` where the
/// document said `2.0`.
///
/// This does **not** run [`check_types`]; use [`from_value`] unless the typed value is built
/// in several steps ([`deserialize_value_with`]).
pub fn deserialize_value<T: DeserializeOwned>(document: &Value) -> Result<T, StrictJsonError> {
    deserialize_value_with(document, serde_json::from_value::<T>)?
        .map_err(|e| StrictJsonError::Decode(e.to_string()))
}

/// [`deserialize_value`] for a typed value that is built in several steps: `decode` is given
/// the document as the typed decoding reads it (numbers by value) and does all of its typed
/// steps on it. It runs once, or twice when its first result is an error and the document has
/// a negative zero (the second reading described in [`deserialize_value`]); the result of the
/// last run is returned.
///
/// The outer error is a number of the document with no finite binary64 value.
pub fn deserialize_value_with<T, E>(
    document: &Value,
    decode: impl Fn(serde_json::Value) -> Result<T, E>,
) -> Result<Result<T, E>, StrictJsonError> {
    let first = decode(document.to_serde(NegativeZero::Float)?);
    if first.is_err() && document.has_negative_zero() {
        return Ok(decode(document.to_serde(NegativeZero::Integer)?));
    }
    Ok(first)
}

/// Decodes a parsed document into `T` ([`deserialize_value`]) and checks the result with
/// [`check_types`].
pub fn from_value<T: DeserializeOwned + Serialize>(document: &Value) -> Result<T, StrictJsonError> {
    let value: T = deserialize_value(document)?;
    check_types(document, &value)?;
    Ok(value)
}

/// Checks that `bytes` is strict JSON, decodes it into `T` ([`from_value`]: numbers by value)
/// and checks the result with [`check_types`].
pub fn from_slice<T: DeserializeOwned + Serialize>(bytes: &[u8]) -> Result<T, StrictJsonError> {
    from_value(&parse(bytes)?)
}

/// [`from_slice`] for text.
pub fn from_str<T: DeserializeOwned + Serialize>(text: &str) -> Result<T, StrictJsonError> {
    from_slice(text.as_bytes())
}

/// Checks that `document` has, at every place the typed `value` also writes, the JSON type
/// the value writes there.
///
/// `serde` reads more documents than the contracts allow. A derived struct can be read from
/// an array of its members in declaration order (`[true,false]` for `{"a":true,"b":false}`),
/// a tagged enum from an array that starts with the tag, a unit variant from
/// `{"name":null}`, and the tag of an enum nested in another tagged enum from the *index* of
/// the variant (`"kind":0`). Each gives a typed value from a document the JSON Schema
/// rejects. Writing the value back and comparing JSON types place by place refuses all of
/// them without knowing the types involved.
///
/// Only types are compared, never values, and only where both sides have something: a member
/// the document omits or the value does not write is skipped, and so is a `null` of the
/// document (what a `null` may stand for is decided by the type). A number the type cannot
/// hold (it would be written as `null`) is refused.
pub fn check_types<T: Serialize + ?Sized>(
    document: &Value,
    value: &T,
) -> Result<(), StrictJsonError> {
    let written = serde_json::to_value(value).map_err(|e| {
        StrictJsonError::Decode(format!("the decoded value cannot be written back: {e}"))
    })?;
    let mut path = String::new();
    match type_mismatch(document, &written, &mut path) {
        Some(what) => {
            let place = if path.is_empty() {
                "the document".to_owned()
            } else {
                format!("`{path}`")
            };
            Err(StrictJsonError::Decode(format!("{place} {what}")))
        }
        None => Ok(()),
    }
}

/// First place, in document order, where the two trees have different JSON types; `path` is
/// left pointing at it.
fn type_mismatch(
    document: &Value,
    written: &serde_json::Value,
    path: &mut String,
) -> Option<String> {
    use serde_json::Value as Written;
    let expected = match (document, written) {
        (Value::Null, _)
        | (Value::Bool(_), Written::Bool(_))
        | (Value::Number(_), Written::Number(_))
        | (Value::String(_), Written::String(_)) => return None,
        (Value::Array(items), Written::Array(written_items)) => {
            for (index, (item, written_item)) in items.iter().zip(written_items).enumerate() {
                let length = path.len();
                path.push_str(&format!("[{index}]"));
                if let Some(what) = type_mismatch(item, written_item, path) {
                    return Some(what);
                }
                path.truncate(length);
            }
            return None;
        }
        (Value::Object(members), Written::Object(written_members)) => {
            for (key, member) in members {
                let Some(written_member) = written_members.get(key) else {
                    continue;
                };
                let length = path.len();
                if !path.is_empty() {
                    path.push('.');
                }
                path.push_str(key);
                if let Some(what) = type_mismatch(member, written_member, path) {
                    return Some(what);
                }
                path.truncate(length);
            }
            return None;
        }
        (Value::Number(number), Written::Null) => {
            return Some(format!(
                "holds {}, a number the type cannot represent",
                number.literal()
            ));
        }
        (_, Written::Null) => "null",
        (_, Written::Bool(_)) => "a boolean",
        (_, Written::Number(_)) => "a number",
        (_, Written::String(_)) => "a string",
        (_, Written::Array(_)) => "an array",
        (_, Written::Object(_)) => "an object",
    };
    let found = match document {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    };
    Some(format!("is {found} where the contract has {expected}"))
}

struct Parser<'a> {
    src: &'a [u8],
    text: &'a str,
    pos: usize,
}

impl Parser<'_> {
    fn err(&self, what: &'static str) -> StrictJsonError {
        StrictJsonError::Syntax {
            offset: self.pos,
            what,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek() {
            self.pos += 1;
        }
    }

    fn literal(&mut self, word: &'static str, value: Value) -> Result<Value, StrictJsonError> {
        if self.src[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(value)
        } else {
            Err(self.err("invalid literal"))
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, StrictJsonError> {
        match self.peek() {
            None => Err(self.err("unexpected end of input")),
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => self.string().map(Value::String),
            Some(b't') => self.literal("true", Value::Bool(true)),
            Some(b'f') => self.literal("false", Value::Bool(false)),
            Some(b'n') => self.literal("null", Value::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.err("unexpected character")),
        }
    }

    fn enter(&self, depth: usize) -> Result<usize, StrictJsonError> {
        if depth >= MAX_DEPTH {
            Err(StrictJsonError::TooDeep { offset: self.pos })
        } else {
            Ok(depth + 1)
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value, StrictJsonError> {
        let depth = self.enter(depth)?;
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Value::Array(items));
        }
        loop {
            self.skip_ws();
            items.push(self.value(depth)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Value::Array(items));
                }
                _ => return Err(self.err("expected `,` or `]`")),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, StrictJsonError> {
        let depth = self.enter(depth)?;
        self.pos += 1; // '{'
        let mut members: Vec<(String, Value)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Value::Object(members));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(self.err("expected a string key"));
            }
            let key = self.string()?;
            if !seen.insert(key.clone()) {
                return Err(StrictJsonError::DuplicateKey {
                    offset: self.pos,
                    key,
                });
            }
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(self.err("expected `:`"));
            }
            self.pos += 1;
            self.skip_ws();
            let value = self.value(depth)?;
            members.push((key, value));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Value::Object(members));
                }
                _ => return Err(self.err("expected `,` or `}`")),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, StrictJsonError> {
        let digits = self
            .src
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| self.err("truncated \\u escape"))?;
        let mut code = 0u32;
        for &d in digits {
            let v = (d as char)
                .to_digit(16)
                .ok_or_else(|| self.err("invalid \\u escape"))?;
            code = code * 16 + v;
        }
        self.pos += 4;
        Ok(code)
    }

    fn string(&mut self) -> Result<String, StrictJsonError> {
        self.pos += 1; // opening quote
        let mut out = String::new();
        loop {
            let start = self.pos;
            // Copy the run of ordinary characters in one go.
            while let Some(b) = self.peek() {
                if b == b'"' || b == b'\\' || b < 0x20 {
                    break;
                }
                self.pos += 1;
            }
            // `start..pos` lies on character boundaries: it stops only at ASCII bytes.
            out.push_str(&self.text[start..self.pos]);
            match self.peek() {
                None => return Err(self.err("unterminated string")),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.pos += 1;
                    let esc = self.peek().ok_or_else(|| self.err("unterminated escape"))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => out.push(self.unicode_escape()?),
                        _ => return Err(self.err("invalid escape")),
                    }
                }
                Some(_) => return Err(self.err("unescaped control character in string")),
            }
        }
    }

    /// Decodes the code point after `\u`, joining a surrogate pair.
    fn unicode_escape(&mut self) -> Result<char, StrictJsonError> {
        let first = self.hex4()?;
        let code = match first {
            0xD800..=0xDBFF => {
                if self.src.get(self.pos..self.pos + 2) != Some(b"\\u") {
                    return Err(self.err("lone surrogate in \\u escape"));
                }
                self.pos += 2;
                let second = self.hex4()?;
                if !(0xDC00..=0xDFFF).contains(&second) {
                    return Err(self.err("lone surrogate in \\u escape"));
                }
                0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
            }
            0xDC00..=0xDFFF => return Err(self.err("lone surrogate in \\u escape")),
            other => other,
        };
        char::from_u32(code).ok_or_else(|| self.err("invalid code point"))
    }

    fn digits(&mut self) -> usize {
        let start = self.pos;
        while let Some(b'0'..=b'9') = self.peek() {
            self.pos += 1;
        }
        self.pos - start
    }

    fn number(&mut self) -> Result<Value, StrictJsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(self.err("invalid number")),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if self.digits() == 0 {
                return Err(self.err("digits expected after the decimal point"));
            }
        }
        if let Some(b'e' | b'E') = self.peek() {
            self.pos += 1;
            if let Some(b'+' | b'-') = self.peek() {
                self.pos += 1;
            }
            if self.digits() == 0 {
                return Err(self.err("digits expected in the exponent"));
            }
        }
        Ok(Value::Number(Number(self.text[start..self.pos].to_owned())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(text: &str) -> Value {
        parse(text.as_bytes()).unwrap_or_else(|e| panic!("{text:?} should parse: {e}"))
    }

    fn bad(text: &str) -> StrictJsonError {
        match parse(text.as_bytes()) {
            Ok(v) => panic!("{text:?} should be rejected, got {v:?}"),
            Err(e) => e,
        }
    }

    #[test]
    fn accepts_plain_documents() {
        let v = ok(r#" {"a": [1, 2.5, -3e2, true, false, null], "b": {"c": "d"}} "#);
        assert_eq!(
            v.get("b").and_then(|b| b.get("c")).and_then(Value::as_str),
            Some("d")
        );
        assert!(ok("[]") == Value::Array(vec![]));
        assert!(ok("{}").is_object());
        assert_eq!(ok("\"x\"").as_str(), Some("x"));
        // Surrounding whitespace (including a carriage return) is allowed by the grammar.
        assert!(ok("{}\r").is_object());
    }

    #[test]
    fn rejects_duplicate_keys_at_any_level() {
        assert!(matches!(
            bad(r#"{"a":1,"a":2}"#),
            StrictJsonError::DuplicateKey { key, .. } if key == "a"
        ));
        assert!(matches!(
            bad(r#"{"x":[{"k":1,"k":1}]}"#),
            StrictJsonError::DuplicateKey { .. }
        ));
        // Keys are compared after decoding escapes: "a" and "\u0061" are the same key.
        assert!(matches!(
            bad(r#"{"a":1,"\u0061":2}"#),
            StrictJsonError::DuplicateKey { .. }
        ));
        // The same key in sibling objects is fine.
        ok(r#"[{"k":1},{"k":2}]"#);
    }

    #[test]
    fn rejects_non_json_literals_and_bom() {
        for text in [
            "NaN",
            "[Infinity]",
            "[-Infinity]",
            "{\"a\":nan}",
            "[1,]",
            "{\"a\":1,}",
            "01",
            "1.",
            ".5",
            "+1",
            "1e",
            "'x'",
            "[1 2]",
            "{\"a\" 1}",
            "{a:1}",
            "tru",
            "",
            "   ",
            "{} {}",
            "\"a\nb\"",
            "\"\\x\"",
            "\"\\u12\"",
            "\"\\ud800\"",
            "\"\\udc00\\ud800\"",
            "\"\\ud800\\u0041\"",
        ] {
            let e = bad(text);
            assert!(
                matches!(e, StrictJsonError::Syntax { .. }),
                "{text:?} gave {e:?}"
            );
        }
        assert_eq!(parse(b"\xEF\xBB\xBF{}").unwrap_err(), StrictJsonError::Bom);
        assert_eq!(
            parse(b"{\"a\":\"\xFF\"}").unwrap_err(),
            StrictJsonError::InvalidUtf8
        );
    }

    #[test]
    fn decodes_escapes_and_surrogate_pairs() {
        assert_eq!(
            ok(r#""a\"\\\/\b\f\n\r\t\u00e9\ud83d\ude00""#).as_str(),
            Some("a\"\\/\u{8}\u{c}\n\r\té😀")
        );
        // Raw non-ASCII text is kept as is.
        assert_eq!(ok("\"válido\"").as_str(), Some("válido"));
    }

    #[test]
    fn numbers_keep_their_literal() {
        let n = |text: &str| ok(text).as_number().cloned().unwrap();
        assert!(n("12").is_integer_literal());
        assert_eq!(n("12").as_u64(), Some(12));
        assert!(!n("12.0").is_integer_literal());
        assert_eq!(n("12.0").as_u64(), None);
        assert_eq!(n("1.2e1").as_u64(), None);
        assert_eq!(n("1e0").as_u64(), None);
        assert_eq!(n("-0").as_u64(), Some(0));
        assert_eq!(n("-1").as_u64(), None);
        assert_eq!(n("9007199254740991").as_u64(), Some((1 << 53) - 1));
        // Larger than u64: still an integer literal, but it has no u64 value.
        assert!(n("99999999999999999999999").is_integer_literal());
        assert_eq!(n("99999999999999999999999").as_u64(), None);
        assert_eq!(n("2.5").as_f64(), Some(2.5));
        // Grammatically valid, but it has no finite binary64 value.
        assert_eq!(n("1e999").as_f64(), None);
        assert_eq!(n("-1.5E+3").literal(), "-1.5E+3");
    }

    #[test]
    fn numbers_have_an_exact_integer_value_whatever_their_spelling() {
        let n = |text: &str| ok(text).as_number().cloned().unwrap();
        for (text, expected) in [
            ("12", Some((false, 12))),
            ("12.0", Some((false, 12))),
            ("12.000", Some((false, 12))),
            ("1.2e1", Some((false, 12))),
            ("1.2E+1", Some((false, 12))),
            ("120e-1", Some((false, 12))),
            ("0.0012e4", Some((false, 12))),
            ("1200.0e-2", Some((false, 12))),
            ("-12", Some((true, 12))),
            ("-1.2e1", Some((true, 12))),
            ("0", Some((false, 0))),
            ("-0", Some((false, 0))),
            ("-0.0", Some((false, 0))),
            ("0e99999999999999999999999", Some((false, 0))),
            ("0.000e-5", Some((false, 0))),
            ("12.5", None),
            ("1.2e0", None),
            ("1e-1", None),
            ("125e-1", None),
            ("1e-99999999999999999999999", None),
            ("1e99999999999999999999999", None),
            // Exact in decimal: no detour through binary64.
            ("9007199254740993", Some((false, 9_007_199_254_740_993))),
            ("9007199254740993.0", Some((false, 9_007_199_254_740_993))),
            ("9.007199254740993e15", Some((false, 9_007_199_254_740_993))),
            ("18446744073709551615", Some((false, u64::MAX))),
            ("1.8446744073709551615e19", Some((false, u64::MAX))),
            ("18446744073709551616", None),
            ("1.8446744073709551616e19", None),
            ("1e19", Some((false, 10_000_000_000_000_000_000))),
            ("1e20", None),
            ("99999999999999999999999", None),
        ] {
            assert_eq!(n(text).integer(), expected, "{text}");
            let unsigned = match expected {
                Some((false, magnitude)) => Some(magnitude),
                _ => None,
            };
            assert_eq!(n(text).as_u64_value(), unsigned, "{text}");
        }
        // The literal form is still told apart where a contract demands it.
        assert_eq!(n("12.0").as_u64(), None);
        assert_eq!(n("12.0").as_u64_value(), Some(12));
    }

    #[test]
    fn typed_decoding_reads_numbers_by_value() {
        #[derive(serde::Deserialize, serde::Serialize, Debug, PartialEq)]
        #[serde(deny_unknown_fields)]
        struct P {
            a: u32,
            b: i8,
            x: f32,
        }
        let expected = Ok(P {
            a: 7,
            b: -2,
            x: 3.0,
        });
        assert_eq!(from_str::<P>(r#"{"a":7,"b":-2,"x":3}"#), expected);
        assert_eq!(from_str::<P>(r#"{"a":7.0,"b":-2.0,"x":3.0}"#), expected);
        assert_eq!(from_str::<P>(r#"{"a":0.7e1,"b":-20e-1,"x":3E0}"#), expected);
        // `-0` is the integer zero.
        assert_eq!(
            from_str::<P>(r#"{"a":-0,"b":-0.0,"x":-0.0}"#),
            Ok(P { a: 0, b: 0, x: 0.0 })
        );
        for text in [
            r#"{"a":7.5,"b":0,"x":0}"#,
            r#"{"a":-7,"b":0,"x":0}"#,
            r#"{"a":4294967296.0,"b":0,"x":0}"#,
            r#"{"a":0,"b":128,"x":0}"#,
            r#"{"a":0,"b":1e400,"x":0}"#,
            r#"{"a":0,"b":0,"x":1e400}"#,
            r#"{"a":0,"b":0,"x":1e39}"#,
        ] {
            assert!(
                matches!(from_str::<P>(text), Err(StrictJsonError::Decode(_))),
                "{text}"
            );
        }
        // A tagged enum buffers its content; the integer still arrives as one.
        #[derive(serde::Deserialize, serde::Serialize, Debug, PartialEq)]
        #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
        enum Tagged {
            Count { n: u64 },
        }
        assert_eq!(
            from_str::<Tagged>(r#"{"kind":"count","n":9007199254740991.0}"#),
            Ok(Tagged::Count { n: (1 << 53) - 1 })
        );
        // `deserialize_value` is the typed step alone; `from_value` adds the type check.
        let document = parse(br#"{"a":1e0,"b":0,"x":0.5}"#).unwrap();
        assert_eq!(
            deserialize_value::<P>(&document),
            Ok(P { a: 1, b: 0, x: 0.5 })
        );
        assert_eq!(
            from_value::<P>(&document),
            deserialize_value::<P>(&document)
        );
    }

    #[test]
    fn negative_zero_keeps_its_sign_in_floating_point_members() {
        #[derive(serde::Deserialize, serde::Serialize, Debug, PartialEq)]
        #[serde(deny_unknown_fields)]
        struct P {
            n: u32,
            x: f32,
            y: f64,
            open: serde_json::Value,
        }
        let n = |text: &str| ok(text).as_number().cloned().unwrap();
        for literal in ["-0", "-0.0", "-0e0", "-0.000E+7"] {
            assert!(n(literal).is_negative_zero(), "{literal}");
        }
        for literal in ["0", "0.0", "-1", "-0.1", "-1e-400", "1e-400"] {
            assert!(!n(literal).is_negative_zero(), "{literal}");
        }
        // Every spelling of a negative zero is the binary negative zero where a float is read.
        for literal in ["-0.0", "-0", "-0e0", "-0.00"] {
            let text = format!(r#"{{"n":0,"x":{literal},"y":{literal},"open":[{literal}]}}"#);
            let read: P = from_str(&text).unwrap_or_else(|e| panic!("{literal}: {e}"));
            assert_eq!(read.x.to_bits(), (-0.0f32).to_bits(), "{literal}");
            assert_eq!(read.y.to_bits(), (-0.0f64).to_bits(), "{literal}");
            // What this crate writes is read back bit for bit.
            let written = serde_json::to_string(&read).unwrap();
            assert_eq!(written, r#"{"n":0,"x":-0.0,"y":-0.0,"open":[-0.0]}"#);
            let again: P = from_str(&written).unwrap();
            assert_eq!(again.x.to_bits(), read.x.to_bits());
            assert_eq!(again.y.to_bits(), read.y.to_bits());
        }
        // A positive zero stays positive.
        let read: P = from_str(r#"{"n":0,"x":0.0,"y":0,"open":null}"#).unwrap();
        assert_eq!((read.x.to_bits(), read.y.to_bits()), (0, 0));
        // An integer member written as a negative zero is the integer 0, as for JSON Schema.
        // The document is then read with every negative zero as 0.
        for literal in ["-0", "-0.0", "-0e5"] {
            let text = format!(r#"{{"n":{literal},"x":-0.0,"y":1.5,"open":{literal}}}"#);
            let read: P = from_str(&text).unwrap_or_else(|e| panic!("{literal}: {e}"));
            assert_eq!(read.n, 0, "{literal}");
            assert_eq!(read.x.to_bits(), 0, "{literal}");
            assert_eq!(read.open, serde_json::json!(0), "{literal}");
        }
        // The second reading does not rescue a document that is wrong for another reason.
        assert!(matches!(
            from_str::<P>(r#"{"n":-0.0,"x":"a","y":0,"open":0}"#),
            Err(StrictJsonError::Decode(_))
        ));
        assert!(matches!(
            from_str::<P>(r#"{"n":-1,"x":-0.0,"y":0,"open":0}"#),
            Err(StrictJsonError::Decode(_))
        ));
    }

    #[test]
    fn depth_is_limited() {
        let deep_ok = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        ok(&deep_ok);
        let too_deep = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert!(matches!(
            parse(too_deep.as_bytes()),
            Err(StrictJsonError::TooDeep { .. })
        ));
    }

    #[test]
    fn typed_decoding_goes_through_the_strict_check() {
        #[derive(serde::Deserialize, serde::Serialize, Debug, PartialEq)]
        struct P {
            a: u32,
        }
        assert_eq!(from_str::<P>(r#"{"a":7}"#), Ok(P { a: 7 }));
        // serde_json alone accepts a duplicate key in a generic value and keeps the last one.
        let lenient: serde_json::Value = serde_json::from_str(r#"{"a":1,"a":7}"#).unwrap();
        assert_eq!(lenient, serde_json::json!({"a": 7}));
        assert!(matches!(
            from_str::<P>(r#"{"a":1,"a":7}"#),
            Err(StrictJsonError::DuplicateKey { .. })
        ));
        assert!(matches!(
            from_str::<P>(r#"{"a":"x"}"#),
            Err(StrictJsonError::Decode(_))
        ));
    }

    /// The documents `serde` would read although the contract types are different.
    #[test]
    fn typed_decoding_keeps_the_json_types_of_the_contract() {
        use serde::{Deserialize, Serialize};

        #[derive(Deserialize, Serialize, Debug, PartialEq)]
        #[serde(deny_unknown_fields)]
        struct Inner {
            on: bool,
            level: f32,
        }
        #[derive(Deserialize, Serialize, Debug, PartialEq)]
        #[serde(rename_all = "snake_case")]
        enum Colour {
            Red,
            Green,
        }
        #[derive(Deserialize, Serialize, Debug, PartialEq)]
        #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
        enum Event {
            Started { inner: Inner },
            Stopped { colour: Colour },
        }
        #[derive(Deserialize, Serialize, Debug, PartialEq)]
        #[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
        enum Message {
            Event {
                seq: u64,
                data: Event,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                note: Option<String>,
            },
        }

        let good =
            r#"{"type":"event","seq":1,"data":{"kind":"started","inner":{"on":true,"level":1}}}"#;
        let expected = Message::Event {
            seq: 1,
            data: Event::Started {
                inner: Inner {
                    on: true,
                    level: 1.0,
                },
            },
            note: None,
        };
        assert_eq!(from_str::<Message>(good), Ok(expected));
        // An explicit null and an absent member are the type's business, not a type mismatch.
        assert!(
            from_str::<Message>(&good.replacen("\"seq\":1", "\"seq\":1,\"note\":null", 1)).is_ok()
        );

        let refused = [
            // A struct as the array of its members.
            (
                r#"{"type":"event","seq":1,"data":{"kind":"started","inner":[true,1]}}"#,
                "`data.inner` is an array where the contract has an object",
            ),
            // The tag of a nested enum as the index of the variant.
            (
                r#"{"type":"event","seq":1,"data":{"kind":0,"inner":{"on":true,"level":1}}}"#,
                "`data.kind` is a number where the contract has a string",
            ),
            // A tagged enum as an array that starts with the tag.
            (
                r#"{"type":"event","seq":1,"data":["started",{"on":true,"level":1}]}"#,
                "`data` is an array where the contract has an object",
            ),
            // A unit variant as an object.
            (
                r#"{"type":"event","seq":1,"data":{"kind":"stopped","colour":{"green":null}}}"#,
                "`data.colour` is an object where the contract has a string",
            ),
            // A number the type cannot hold.
            (
                r#"{"type":"event","seq":1,"data":{"kind":"started","inner":{"on":true,"level":1e39}}}"#,
                "`data.inner.level` holds 1e39, a number the type cannot represent",
            ),
        ];
        for (text, why) in refused {
            // serde_json alone reads every one of them.
            assert!(serde_json::from_str::<Message>(text).is_ok(), "{text}");
            assert_eq!(
                from_str::<Message>(text),
                Err(StrictJsonError::Decode(why.to_owned())),
                "{text}"
            );
        }
        // At the root, and inside arrays.
        assert_eq!(
            from_str::<Inner>("[true,1]"),
            Err(StrictJsonError::Decode(
                "the document is an array where the contract has an object".to_owned()
            ))
        );
        assert_eq!(
            from_str::<Vec<Inner>>(r#"[{"on":true,"level":1},[false,2]]"#),
            Err(StrictJsonError::Decode(
                "`[1]` is an array where the contract has an object".to_owned()
            ))
        );
    }
}
