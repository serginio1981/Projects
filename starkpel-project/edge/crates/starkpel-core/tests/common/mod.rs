//! Helpers shared by the integration tests: locating and reading the contract files.
//!
//! A contract file that is missing makes the calling test fail with a message that names it;
//! nothing is skipped.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use serde_json::Value;

/// Root of the language-independent contracts.
pub const CONTRACTS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../contracts");

/// Path of a file under the contracts directory.
pub fn contract_path(relative: &str) -> PathBuf {
    Path::new(CONTRACTS_DIR).join(relative)
}

/// Reads a contract file, failing the test with a clear message if it is not there.
pub fn read_contract(relative: &str) -> Vec<u8> {
    let path = contract_path(relative);
    std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "required contract file `{relative}` cannot be read at {}: {e}. \
             The contracts are the source of truth of these tests; restore the file.",
            path.display()
        )
    })
}

/// Reads and parses a JSON contract file.
pub fn read_contract_json(relative: &str) -> Value {
    let bytes = read_contract(relative);
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("contract file `{relative}` is not JSON: {e}"))
}

/// Names (not paths) of the entries of a contract directory, sorted.
pub fn list_contract_dir(relative: &str) -> Vec<String> {
    let path = contract_path(relative);
    let entries = std::fs::read_dir(&path).unwrap_or_else(|e| {
        panic!("required contract directory `{relative}` cannot be read at {}: {e}", path.display())
    });
    let mut names: Vec<String> = entries
        .map(|entry| {
            entry
                .unwrap_or_else(|e| panic!("cannot list `{relative}`: {e}"))
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// A member of a JSON object, failing with the name of the vector when it is absent.
pub fn member<'a>(value: &'a Value, name: &str, context: &str) -> &'a Value {
    value
        .get(name)
        .unwrap_or_else(|| panic!("{context}: member `{name}` is missing from the vector"))
}

/// A string member.
pub fn text<'a>(value: &'a Value, name: &str, context: &str) -> &'a str {
    member(value, name, context)
        .as_str()
        .unwrap_or_else(|| panic!("{context}: member `{name}` is not a string"))
}

/// An unsigned integer member.
pub fn uint(value: &Value, name: &str, context: &str) -> u64 {
    member(value, name, context)
        .as_u64()
        .unwrap_or_else(|| panic!("{context}: member `{name}` is not an unsigned integer"))
}

/// An array member.
pub fn list<'a>(value: &'a Value, name: &str, context: &str) -> &'a [Value] {
    member(value, name, context)
        .as_array()
        .unwrap_or_else(|| panic!("{context}: member `{name}` is not an array"))
}

/// A hexadecimal member decoded to bytes.
pub fn hex_bytes(value: &Value, name: &str, context: &str) -> Vec<u8> {
    hex::decode(text(value, name, context))
        .unwrap_or_else(|e| panic!("{context}: member `{name}` is not hexadecimal: {e}"))
}

/// Whether two JSON values are the same document: same structure, same strings and
/// booleans, numbers equal as numbers (`1` and `1.0` are the same JSON number). Returns the
/// path of the first difference.
pub fn first_difference(a: &Value, b: &Value, path: &str) -> Option<String> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let same = match (x.as_u64(), y.as_u64(), x.as_i64(), y.as_i64()) {
                (Some(p), Some(q), _, _) => p == q,
                (_, _, Some(p), Some(q)) => p == q,
                _ => x.as_f64() == y.as_f64(),
            };
            (!same).then(|| format!("{path}: {x} != {y}"))
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                return Some(format!("{path}: {} items != {} items", x.len(), y.len()));
            }
            x.iter()
                .zip(y)
                .enumerate()
                .find_map(|(i, (p, q))| first_difference(p, q, &format!("{path}/{i}")))
        }
        (Value::Object(x), Value::Object(y)) => {
            for key in x.keys() {
                if !y.contains_key(key) {
                    return Some(format!("{path}/{key}: missing after the round trip"));
                }
            }
            for key in y.keys() {
                if !x.contains_key(key) {
                    return Some(format!("{path}/{key}: added by the round trip"));
                }
            }
            x.iter().find_map(|(key, p)| first_difference(p, &y[key], &format!("{path}/{key}")))
        }
        _ => (a != b).then(|| format!("{path}: {a} != {b}")),
    }
}
