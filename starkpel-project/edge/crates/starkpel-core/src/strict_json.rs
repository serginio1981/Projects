//! Strict JSON as required by the contracts (`contracts/README.md`, section 2, rule 2).
//!
//! A document is strict JSON when it is valid UTF-8 **without BOM**, follows the RFC 8259
//! grammar (so no `NaN` / `Infinity`), and has **no duplicate keys** at any nesting level.
//! `serde_json` alone silently keeps the last duplicate, so every component that receives JSON
//! from outside (WebSocket text frames, MQTT payloads, signed payloads, session-log lines) must
//! go through [`parse`] or [`from_slice`].
//!
//! Numbers keep their literal text: the session-log verifier needs to tell `12` from `12.0`.

use std::collections::HashSet;

use serde::de::DeserializeOwned;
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
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        self.0.parse::<f64>().ok().filter(|v| v.is_finite())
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

/// Checks that `bytes` is strict JSON and then decodes it into `T` with `serde_json`.
pub fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, StrictJsonError> {
    parse(bytes)?;
    serde_json::from_slice(bytes).map_err(|e| StrictJsonError::Decode(e.to_string()))
}

/// [`from_slice`] for text.
pub fn from_str<T: DeserializeOwned>(text: &str) -> Result<T, StrictJsonError> {
    from_slice(text.as_bytes())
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
        assert_eq!(
            parse(b"\xEF\xBB\xBF{}").unwrap_err(),
            StrictJsonError::Bom
        );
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
        #[derive(serde::Deserialize, Debug, PartialEq)]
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
}
