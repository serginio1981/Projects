//! Helpers shared by the integration tests: locating and reading the contract files, and
//! mutating JSON documents.
//!
//! A contract file that is missing makes the calling test fail with a message that names it;
//! nothing is skipped.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use starkpel_core::strict_json;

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
        panic!(
            "required contract directory `{relative}` cannot be read at {}: {e}",
            path.display()
        )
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
            x.iter()
                .find_map(|(key, p)| first_difference(p, &y[key], &format!("{path}/{key}")))
        }
        _ => (a != b).then(|| format!("{path}: {a} != {b}")),
    }
}

// ---------------------------------------------------------------------------------------------
// Mutations
// ---------------------------------------------------------------------------------------------

/// JSON pointers of every node of a document, the root (`""`) first.
pub fn pointers(node: &Value, here: String, out: &mut Vec<String>) {
    out.push(here.clone());
    match node {
        Value::Object(members) => {
            for (key, child) in members {
                let escaped = key.replace('~', "~0").replace('/', "~1");
                pointers(child, format!("{here}/{escaped}"), out);
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                pointers(child, format!("{here}/{index}"), out);
            }
        }
        _ => {}
    }
}

/// What a mutation does to one node.
pub enum Change {
    Replace(Value),
    Remove,
}

/// Applies `change` at `pointer`; `None` when it does not apply (removing the root).
pub fn mutate(document: &Value, pointer: &str, change: Change) -> Option<Value> {
    let mut mutant = document.clone();
    match change {
        Change::Replace(value) => *mutant.pointer_mut(pointer)? = value,
        Change::Remove => {
            let (parent, token) = pointer.rsplit_once('/')?;
            let key = token.replace("~1", "/").replace("~0", "~");
            match mutant.pointer_mut(parent)? {
                Value::Object(members) => {
                    members.remove(&key)?;
                }
                Value::Array(items) => {
                    items.remove(key.parse().ok()?);
                }
                _ => return None,
            }
        }
    }
    Some(mutant)
}

/// The node of a strict-JSON tree at a JSON pointer.
pub fn strict_at<'a>(
    root: &'a strict_json::Value,
    pointer: &str,
) -> Option<&'a strict_json::Value> {
    let mut node = root;
    for token in pointer.split('/').skip(1) {
        let key = token.replace("~1", "/").replace("~0", "~");
        node = match node {
            strict_json::Value::Object(_) => node.get(&key)?,
            strict_json::Value::Array(items) => items.get(key.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(node)
}

pub fn strict_to_json(node: &strict_json::Value) -> Value {
    match node {
        strict_json::Value::Null => Value::Null,
        strict_json::Value::Bool(flag) => json!(flag),
        strict_json::Value::Number(number) => serde_json::from_str(number.literal())
            .unwrap_or_else(|e| panic!("number literal {}: {e}", number.literal())),
        strict_json::Value::String(text) => json!(text),
        strict_json::Value::Array(items) => {
            Value::Array(items.iter().map(strict_to_json).collect())
        }
        strict_json::Value::Object(members) => Value::Object(
            members
                .iter()
                .map(|(k, v)| (k.clone(), strict_to_json(v)))
                .collect(),
        ),
    }
}

/// Every way of writing one object of `document` as the array of its members, in the order
/// `written` (the same document as its DTO serializes it) has them: `(JSON pointer, mutant)`.
/// `serde` reads a derived struct from such an array; the contracts do not allow it.
pub fn member_array_mutants(document: &Value, written: &[u8]) -> Vec<(String, Value)> {
    let ordered = starkpel_core::strict_json::parse(written)
        .unwrap_or_else(|e| panic!("the DTO wrote something that is not strict JSON: {e}"));
    let mut sites = Vec::new();
    pointers(document, String::new(), &mut sites);
    let mut out = Vec::new();
    for pointer in sites {
        if let Some(strict_json::Value::Object(members)) = strict_at(&ordered, &pointer) {
            let values = members
                .iter()
                .map(|(_, value)| strict_to_json(value))
                .collect();
            if let Some(mutant) = mutate(document, &pointer, Change::Replace(Value::Array(values)))
            {
                out.push((pointer, mutant));
            }
        }
    }
    out
}
