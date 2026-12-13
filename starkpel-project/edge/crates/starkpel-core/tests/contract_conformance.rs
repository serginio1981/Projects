//! Contract conformance: every DTO of the crate against `contracts/jsonschema/` and
//! `contracts/examples/`.
//!
//! For each schema that has a DTO here:
//!
//! - every `examples/valid/<schema>/*.json` decodes with [`starkpel_core::decode`] (strict
//!   JSON, typed shape, `Validate`), serializes again, the result validates against the schema
//!   with the `jsonschema` crate and is the same document as the original;
//! - every `examples/invalid/<schema>/*.json` is rejected by the schema, and by the DTO unless
//!   it is listed in [`SCHEMA_ONLY`] with the reason. The list is exact: an invalid example the
//!   DTO starts or stops rejecting fails the test, so the README table cannot go stale.
//!
//! A missing schema, directory or example file fails the test; nothing is skipped.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{
    first_difference, list_contract_dir, mutate, pointers, read_contract, read_contract_json,
    strict_at, strict_to_json, Change,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use starkpel_core::{decode, strict_json, Validate};

/// Decodes a document and returns what the DTO serializes back, as it would travel (text).
type RoundTrip = fn(&[u8]) -> Result<Vec<u8>, String>;

fn validated<T>(bytes: &[u8]) -> Result<Vec<u8>, String>
where
    T: DeserializeOwned + Serialize + Validate,
{
    let value: T = decode(bytes).map_err(|e| e.to_string())?;
    serde_json::to_vec(&value).map_err(|e| format!("does not serialize: {e}"))
}

/// For types whose every rule is enforced while deserializing (identifiers, timestamps).
fn parsed<T>(bytes: &[u8]) -> Result<Vec<u8>, String>
where
    T: DeserializeOwned + Serialize,
{
    let value: T = strict_json::from_slice(bytes).map_err(|e| e.to_string())?;
    serde_json::to_vec(&value).map_err(|e| format!("does not serialize: {e}"))
}

/// `common.quaternion`, as a member of a DTO (`common.transform`) and as the value a receiver
/// renormalises.
///
/// `Quaternion` is an alias of `[f32; 4]` and has no rules of its own: they belong to the
/// members that hold one, so the document is decoded as the `rotation` of a transform.
fn quaternion(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut document = br#"{"translation":[0,0,0],"scale":1,"rotation":"#.to_vec();
    document.extend_from_slice(bytes);
    document.push(b'}');
    let transform: starkpel_core::common::Transform =
        decode(&document).map_err(|e| e.to_string())?;
    let q = transform.rotation;
    starkpel_core::math::quat_from_contract(q).map_err(|e| e.to_string())?;
    serde_json::to_vec(&q).map_err(|e| e.to_string())
}

/// `common.base64url`: a string the strict decoder accepts.
fn base64url(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let text: String = strict_json::from_slice(bytes).map_err(|e| e.to_string())?;
    starkpel_core::crypto::base64url_decode(&text).map_err(|e| e.to_string())?;
    serde_json::to_vec(&text).map_err(|e| e.to_string())
}

/// `common.uint53`: an integer a contract may carry in JSON.
fn uint53(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let n: u64 = strict_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if !starkpel_core::time::MonoNs(n).is_contract_safe() {
        return Err(format!("{n} does not fit in 2^53 - 1"));
    }
    serde_json::to_vec(&n).map_err(|e| e.to_string())
}

/// Schema name → DTO. For `common` the key is `common#<definition>`.
fn dto_table() -> BTreeMap<&'static str, RoundTrip> {
    use starkpel_core::{
        command, common as c, crypto, gesture_event, hand, ids, input_script, manifest, mqtt,
        peripheral, session_log, time, ws,
    };
    let mut table: BTreeMap<&'static str, RoundTrip> = BTreeMap::new();
    table.insert("hand-frame", validated::<hand::HandFrame>);
    table.insert("peripheral-state", validated::<peripheral::PeripheralState>);
    table.insert("gesture-event", validated::<gesture_event::GestureEvent>);
    table.insert("runtime-command", validated::<command::RuntimeCommand>);
    table.insert("ws-client-message", validated::<ws::ClientMessage>);
    table.insert("ws-server-message", validated::<ws::ServerMessage>);
    table.insert("session-log-record", validated::<session_log::LogRecord>);
    table.insert("mqtt-envelope", validated::<mqtt::MqttMessage>);
    table.insert("presence", validated::<mqtt::Presence>);
    table.insert("shadow-desired", validated::<mqtt::ShadowDesired>);
    table.insert("shadow-reported", validated::<mqtt::ShadowReported>);
    table.insert("telemetry-metrics", validated::<mqtt::TelemetryMetrics>);
    table.insert("telemetry-latency", validated::<mqtt::TelemetryLatency>);
    table.insert("device-event", validated::<mqtt::DeviceEvent>);
    table.insert("command-request", validated::<mqtt::CommandRequest>);
    table.insert("command-response", validated::<mqtt::CommandResponse>);
    table.insert("signed-envelope", validated::<crypto::SignedEnvelope>);
    table.insert("rehearsal-ticket", validated::<crypto::RehearsalTicket>);
    table.insert("ota-manifest", validated::<crypto::OtaManifest>);
    table.insert("case-manifest", validated::<manifest::CaseManifest>);
    table.insert("deid-attestation", validated::<manifest::DeidAttestation>);
    table.insert(
        "procedure-template",
        validated::<manifest::ProcedureTemplate>,
    );
    table.insert("input-script", validated::<input_script::InputScript>);
    // Definitions of `common` that have examples.
    table.insert("common#annotation", validated::<c::Annotation>);
    table.insert("common#case_ref", validated::<c::CaseRef>);
    table.insert(
        "common#latency_stage_summary",
        validated::<c::LatencyStageSummary>,
    );
    table.insert("common#measurement", validated::<c::Measurement>);
    table.insert("common#plan", validated::<c::Plan>);
    table.insert("common#risk_event", validated::<c::RiskEvent>);
    table.insert("common#transform", validated::<c::Transform>);
    table.insert("common#warning", validated::<c::Warning>);
    table.insert("common#session_user", parsed::<c::SessionUser>);
    table.insert("common#rfc3339_utc", parsed::<time::Timestamp>);
    table.insert("common#uuid", parsed::<ids::CanonicalUuid>);
    table.insert("common#sha256_hex", parsed::<crypto::Sha256Hex>);
    table.insert("common#quaternion", quaternion);
    table.insert("common#base64url", base64url);
    table.insert("common#uint53", uint53);
    table
}

/// Schemas of `contracts/jsonschema/` without a DTO in this crate, with the crate that owns
/// the typed model.
const NO_DTO_HERE: &[(&str, &str)] = &[(
    "view-set-description",
    "typed model in starkpel-lightfield; carried as JSON in ws::DisplayInfo",
)];

/// Invalid examples that only the JSON Schema rejects: the DTO accepts them. Each entry says
/// why. The README of the crate repeats this table.
const SCHEMA_ONLY: &[(&str, &str, &str)] = &[];

/// Every schema of the contracts, by `$id`.
fn all_schemas() -> BTreeMap<String, Value> {
    let mut schemas = BTreeMap::new();
    for file in list_contract_dir("jsonschema") {
        let Some(name) = file.strip_suffix(".schema.json") else {
            panic!("unexpected file `{file}` in contracts/jsonschema");
        };
        let schema = read_contract_json(&format!("jsonschema/{file}"));
        let id = schema["$id"]
            .as_str()
            .unwrap_or_else(|| panic!("schema `{name}` has no $id"))
            .to_owned();
        assert_eq!(
            id,
            format!("urn:starkpel:contracts:v1:{name}"),
            "unexpected $id in `{file}`"
        );
        schemas.insert(name.to_owned(), schema);
    }
    assert!(
        schemas.len() >= 25,
        "contracts/jsonschema has {} schemas; the contracts README announces 25",
        schemas.len()
    );
    schemas
}

/// Validator of one schema (or of one definition of `common`) with every schema registered
/// under its `$id`; nothing is fetched.
fn validator_for(schemas: &BTreeMap<String, Value>, key: &str) -> jsonschema::Validator {
    let root = match key.split_once('#') {
        Some((name, definition)) => {
            assert!(
                schemas[name]["$defs"].get(definition).is_some(),
                "`{name}` has no definition `{definition}`"
            );
            json!({
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "$ref": format!("urn:starkpel:contracts:v1:{name}#/$defs/{definition}"),
            })
        }
        None => schemas
            .get(key)
            .unwrap_or_else(|| panic!("contracts/jsonschema/{key}.schema.json is missing"))
            .clone(),
    };
    let mut options = jsonschema::options();
    for (name, schema) in schemas {
        let resource = jsonschema::Resource::from_contents(schema.clone())
            .unwrap_or_else(|e| panic!("schema `{name}` is not a schema resource: {e}"));
        options.with_resource(format!("urn:starkpel:contracts:v1:{name}"), resource);
    }
    options
        .build(&root)
        .unwrap_or_else(|e| panic!("schema `{key}` does not compile: {e}"))
}

fn schema_errors(validator: &jsonschema::Validator, document: &Value) -> Vec<String> {
    validator
        .iter_errors(document)
        .map(|error| format!("{error} at `{}`", error.instance_path))
        .collect()
}

/// Example files of one schema and kind. For a definition of `common` the files are
/// `<definition>.<case>.json` in the `common` directory.
fn example_files(kind: &str, key: &str) -> Vec<String> {
    let (directory, prefix) = match key.split_once('#') {
        Some((name, definition)) => (name, Some(format!("{definition}."))),
        None => (key, None),
    };
    list_contract_dir(&format!("examples/{kind}/{directory}"))
        .into_iter()
        .filter(|name| name.ends_with(".json") && name != "expectations.json")
        .filter(|name| prefix.as_ref().is_none_or(|p| name.starts_with(p.as_str())))
        .map(|name| format!("examples/{kind}/{directory}/{name}"))
        .collect()
}

#[test]
fn every_schema_has_a_dto_or_a_declared_owner() {
    let schemas = all_schemas();
    let table = dto_table();
    let mut uncovered = Vec::new();
    for name in schemas.keys() {
        let covered = table.contains_key(name.as_str())
            || table
                .keys()
                .any(|key| key.split_once('#').is_some_and(|(n, _)| n == name))
            || NO_DTO_HERE.iter().any(|(n, _)| n == name);
        if !covered {
            uncovered.push(name.clone());
        }
    }
    assert!(
        uncovered.is_empty(),
        "schemas without a DTO in starkpel-core: {uncovered:?}"
    );
    for key in table.keys() {
        let name = key.split_once('#').map_or(*key, |(n, _)| n);
        assert!(
            schemas.contains_key(name),
            "the DTO table names a schema that does not exist: {key}"
        );
    }
    // Every example file of `common` belongs to a definition of the table.
    for kind in ["valid", "invalid"] {
        for file in list_contract_dir(&format!("examples/{kind}/common")) {
            if !file.ends_with(".json") || file == "expectations.json" {
                continue;
            }
            let definition = file.split('.').next().unwrap_or_default();
            assert!(
                table.contains_key(format!("common#{definition}").as_str()),
                "examples/{kind}/common/{file}: no DTO is checked against common#{definition}"
            );
        }
    }
}

#[test]
fn valid_examples_round_trip_and_still_validate() {
    let schemas = all_schemas();
    let mut checked = 0usize;
    let mut failures = Vec::new();
    for (key, round_trip) in dto_table() {
        let validator = validator_for(&schemas, key);
        let files = example_files("valid", key);
        // Definitions of `common` that only have invalid examples (base64url, sha256_hex,
        // uint53) are exercised by the other test.
        if !key.contains('#') {
            assert!(
                files.len() >= 2,
                "`{key}` has {} valid examples; at least 2 expected",
                files.len()
            );
        }
        for file in files {
            let bytes = read_contract(&file);
            let original: Value = serde_json::from_slice(&bytes)
                .unwrap_or_else(|e| panic!("{file} is not JSON: {e}"));
            let before = schema_errors(&validator, &original);
            if !before.is_empty() {
                failures.push(format!(
                    "{file}: the example does not validate with the Rust validator: {before:?}"
                ));
                continue;
            }
            checked += 1;
            let text = match round_trip(&bytes) {
                Ok(text) => text,
                Err(error) => {
                    failures.push(format!(
                        "{file}: valid example rejected by the DTO: {error}"
                    ));
                    continue;
                }
            };
            let again: Value = serde_json::from_slice(&text).unwrap_or_else(|e| {
                panic!("{file}: the DTO serialized something that is not JSON: {e}")
            });
            let after = schema_errors(&validator, &again);
            if !after.is_empty() {
                failures.push(format!(
                    "{file}: the re-serialized document does not validate: {after:?}"
                ));
            }
            if let Some(difference) = first_difference(&original, &again, "") {
                failures.push(format!(
                    "{file}: the round trip changed the document at {difference}"
                ));
            }
            // The serialized form is itself accepted and is a fixed point.
            match round_trip(&text) {
                Ok(second) if second == text => {}
                Ok(_) => failures.push(format!("{file}: serializing twice gives different bytes")),
                Err(error) => {
                    failures.push(format!("{file}: the DTO rejects its own output: {error}"))
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failure(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(checked >= 140, "only {checked} valid examples were checked");
}

#[test]
fn invalid_examples_are_rejected_except_the_declared_schema_only_ones() {
    let schemas = all_schemas();
    let declared: BTreeSet<String> = SCHEMA_ONLY
        .iter()
        .map(|(key, file, _)| format!("{key}/{file}"))
        .collect();
    assert_eq!(
        declared.len(),
        SCHEMA_ONLY.len(),
        "SCHEMA_ONLY has a repeated entry"
    );
    let mut accepted_by_dto = BTreeSet::new();
    let mut failures = Vec::new();
    let mut checked = 0usize;
    for (key, round_trip) in dto_table() {
        let validator = validator_for(&schemas, key);
        let files = example_files("invalid", key);
        if !key.contains('#') {
            assert!(
                files.len() >= 2,
                "`{key}` has {} invalid examples; at least 2 expected",
                files.len()
            );
        }
        for file in files {
            let bytes = read_contract(&file);
            let document: Value = serde_json::from_slice(&bytes)
                .unwrap_or_else(|e| panic!("{file} is not JSON: {e}"));
            checked += 1;
            if validator.is_valid(&document) {
                failures.push(format!(
                    "{file}: the Rust validator accepts an invalid example"
                ));
            }
            if round_trip(&bytes).is_ok() {
                let name = file.rsplit('/').next().unwrap_or_default();
                accepted_by_dto.insert(format!("{key}/{name}"));
            }
        }
    }
    for entry in accepted_by_dto.difference(&declared) {
        failures.push(format!(
            "{entry}: accepted by the DTO but not declared in SCHEMA_ONLY"
        ));
    }
    for entry in declared.difference(&accepted_by_dto) {
        failures.push(format!(
            "{entry}: declared in SCHEMA_ONLY but the DTO rejects it (or the file is gone)"
        ));
    }
    assert!(
        failures.is_empty(),
        "{} failure(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(
        checked >= 140,
        "only {checked} invalid examples were checked"
    );
}

/// The examples of `view-set-description` are checked by starkpel-lightfield; here they must
/// at least be acceptable as the `display.view_set` member this crate carries as JSON.
#[test]
fn view_set_examples_with_a_quilt_fit_the_display_member() {
    use starkpel_core::ws::DisplayInfo;
    let mut with_quilt = 0;
    for file in example_files("valid", "view-set-description") {
        let view_set = read_contract_json(&file);
        let has_quilt = view_set.get("quilt").is_some_and(Value::is_object);
        let display = DisplayInfo { view_set };
        assert_eq!(display.validate().is_ok(), has_quilt, "{file}");
        with_quilt += usize::from(has_quilt);
    }
    assert!(
        with_quilt >= 1,
        "no view-set example with a quilt was found"
    );
}

// ---------------------------------------------------------------------------------------------
// Mutated examples
// ---------------------------------------------------------------------------------------------

/// The single-node mutations tried on `node`, each with a short class name.
fn changes(node: &Value) -> Vec<(&'static str, Change)> {
    use Change::{Remove, Replace};
    let mut out = vec![("remove", Remove)];
    if !node.is_null() {
        out.push(("null", Replace(Value::Null)));
    }
    match node {
        Value::Object(members) => {
            let mut more = members.clone();
            more.insert("zz_unknown".to_owned(), json!(0));
            out.push(("object+unknown-member", Replace(Value::Object(more))));
            if !members.is_empty() {
                out.push(("object-empty", Replace(json!({}))));
            }
        }
        Value::Array(items) => {
            if let Some(last) = items.last() {
                out.push(("array-empty", Replace(json!([]))));
                let mut longer = items.clone();
                longer.push(last.clone());
                out.push(("array-repeat-last", Replace(Value::Array(longer))));
                out.push((
                    "array-drop-last",
                    Replace(Value::Array(items[..items.len() - 1].to_vec())),
                ));
            }
            out.push(("array->object", Replace(json!({}))));
        }
        Value::String(text) => {
            out.push(("string-empty", Replace(json!(""))));
            out.push(("string+lf", Replace(json!(format!("{text}\n")))));
            out.push(("string+space", Replace(json!(format!("{text} ")))));
            if text.to_uppercase() != *text {
                out.push(("string-uppercase", Replace(json!(text.to_uppercase()))));
            }
            if text.to_lowercase() != *text {
                out.push(("string-lowercase", Replace(json!(text.to_lowercase()))));
            }
            out.push((
                "string-long",
                Replace(json!(format!("{text}{}", "a".repeat(300)))),
            ));
            out.push(("string-non-ascii", Replace(json!(format!("{text}\u{e9}")))));
            // serde reads the tag of a nested enum from the index of the variant.
            for index in 0..=40u32 {
                out.push(("string->number", Replace(json!(index))));
            }
            // serde reads a unit variant from an object with the variant name as only key.
            let mut variant = serde_json::Map::new();
            variant.insert(text.clone(), Value::Null);
            out.push(("string->variant-object", Replace(Value::Object(variant))));
        }
        Value::Number(number) => {
            if let Some(n) = number.as_u64() {
                out.push(("integer-negative", Replace(json!(-1))));
                out.push(("integer+half", Replace(json!(n as f64 + 0.5))));
                out.push(("integer-as-float-literal", Replace(json!(n as f64))));
                out.push(("integer-zero", Replace(json!(0))));
                out.push(("integer-plus-one", Replace(json!(n + 1))));
                for big in [
                    256u64,
                    65_536,
                    4_294_967_296,
                    9_007_199_254_740_991,
                    9_007_199_254_740_992,
                ] {
                    out.push(("integer-large", Replace(json!(big))));
                }
            } else {
                let x = number.as_f64().unwrap_or(0.0);
                out.push(("number-negated", Replace(json!(-x))));
                out.push(("number-huge", Replace(json!(1e39))));
                out.push(("number-zero", Replace(json!(0.0))));
                out.push(("number-times-100", Replace(json!(x * 100.0))));
            }
            out.push(("number->string", Replace(json!(number.to_string()))));
        }
        Value::Bool(flag) => {
            out.push(("bool-toggled", Replace(json!(!flag))));
            out.push(("bool->string", Replace(json!(flag.to_string()))));
            out.push(("bool->number", Replace(json!(u8::from(*flag)))));
        }
        Value::Null => out.push(("null->zero", Replace(json!(0)))),
    }
    out
}

/// Places where this crate accepts documents the schema rejects: `(schema, JSON pointer
/// prefix, why)`. The README repeats this table.
const LAXER_THAN_SCHEMA: &[(&str, &str, &str)] = &[(
    "ws-server-message",
    "/data/display/view_set",
    "the view set is carried as JSON; starkpel-lightfield owns the typed model and checks it",
)];

/// Rules the DTOs enforce and the schemas do not: `(schema or "*", mutation class, rule)`.
/// Every entry is a rule written in the contracts (the prose of a schema or a specification).
/// The README repeats this table.
///
/// An integer written with a fraction (`12.0`, class `integer-as-float-literal`) is an integer
/// for JSON Schema and for the DTOs alike: it is not in this list, so this test fails if the
/// typed decoding refuses one again.
const STRICTER_THAN_SCHEMA: &[(&str, &str, &str)] = &[
    (
        "input-script",
        "integer-large",
        "steps in non-decreasing order of t_ms, none later than duration_ms",
    ),
    (
        "input-script",
        "integer-zero",
        "steps in non-decreasing order of t_ms, none later than duration_ms",
    ),
    (
        "ws-client-message",
        "integer-large",
        "a hand_frame with t_capture_ns later than t_ns is refused",
    ),
    (
        "ws-client-message",
        "integer-zero",
        "a hand_frame with t_capture_ns later than t_ns is refused",
    ),
    (
        "shadow-desired",
        "array-repeat-last",
        "at most one entry per case_id",
    ),
    (
        "mqtt-envelope",
        "array-repeat-last",
        "at most one entry per case_id",
    ),
    ("common#quaternion", "number-zero", QUATERNION_NORM),
    ("common#transform", "number-zero", QUATERNION_NORM),
    ("case-manifest", "number-zero", QUATERNION_NORM),
    ("procedure-template", "number-zero", QUATERNION_NORM),
    ("gesture-event", "number-zero", QUATERNION_NORM),
    ("ws-server-message", "number-zero", QUATERNION_NORM),
];

const QUATERNION_NORM: &str = "a quaternion whose norm is below 0.5 is refused (common.quaternion)";

/// Single-node mutations of every valid example: whatever the schema rejects, the DTO rejects
/// too (except the declared places), and whatever only the DTO rejects is a declared rule.
///
/// The classes include the documents `serde` reads from another JSON type: a struct as the
/// array of its members in the order the DTO writes them, the tag of an enum as the index of
/// a variant and a unit variant as an object.
#[test]
fn mutated_examples_are_judged_like_the_schema_judges_them() {
    let schemas = all_schemas();
    let mut mutants = 0usize;
    let mut member_arrays = 0usize;
    let mut laxer = Vec::new();
    let mut stricter: BTreeMap<(String, &'static str), (usize, String)> = BTreeMap::new();
    for (key, round_trip) in dto_table() {
        let validator = validator_for(&schemas, key);
        for file in example_files("valid", key) {
            let bytes = read_contract(&file);
            let document: Value =
                serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{file}: {e}"));
            let written = round_trip(&bytes).unwrap_or_else(|e| panic!("{file}: {e}"));
            let ordered = strict_json::parse(&written).unwrap_or_else(|e| panic!("{file}: {e}"));
            let mut sites = Vec::new();
            pointers(&document, String::new(), &mut sites);
            for pointer in sites {
                let Some(node) = document.pointer(&pointer) else {
                    continue;
                };
                let mut candidates = changes(node);
                if let Some(strict_json::Value::Object(members)) = strict_at(&ordered, &pointer) {
                    let values = members
                        .iter()
                        .map(|(_, value)| strict_to_json(value))
                        .collect();
                    candidates.push((
                        "object->member-array",
                        Change::Replace(Value::Array(values)),
                    ));
                    member_arrays += 1;
                }
                for (class, change) in candidates {
                    let Some(mutant) = mutate(&document, &pointer, change) else {
                        continue;
                    };
                    mutants += 1;
                    let schema_accepts = validator.is_valid(&mutant);
                    let text =
                        serde_json::to_vec(&mutant).unwrap_or_else(|e| panic!("{file}: {e}"));
                    match (schema_accepts, round_trip(&text)) {
                        (false, Ok(_)) => {
                            let declared = LAXER_THAN_SCHEMA.iter().any(|(schema, prefix, _)| {
                                *schema == key && pointer.starts_with(prefix)
                            });
                            if !declared {
                                laxer.push(format!("{file} {pointer} {class}"));
                            }
                        }
                        (true, Err(error)) => {
                            let entry = stricter
                                .entry((key.to_owned(), class))
                                .or_insert((0, String::new()));
                            entry.0 += 1;
                            entry.1 = format!("{file} {pointer}: {error}");
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    let mut failures = Vec::new();
    for case in &laxer {
        failures.push(format!("the DTO accepts what the schema rejects: {case}"));
    }
    for ((key, class), (count, sample)) in &stricter {
        let declared = STRICTER_THAN_SCHEMA
            .iter()
            .any(|(schema, declared_class, _)| {
                (*schema == "*" || schema == key) && declared_class == class
            });
        if !declared {
            failures.push(format!(
                "{key}, {class}: {count} mutant(s) only the DTO rejects, e.g. {sample}"
            ));
        }
    }
    for (schema, class, rule) in STRICTER_THAN_SCHEMA {
        let seen = stricter
            .keys()
            .any(|(key, seen_class)| (*schema == "*" || schema == key) && seen_class == class);
        if !seen {
            failures.push(format!(
                "declared but not observed: {schema}, {class} ({rule})"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failure(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
    // The examples of the contracts gave 82 422 mutants and 626 objects when this was written.
    println!("{mutants} mutants, {member_arrays} objects rewritten as arrays");
    assert!(mutants >= 80_000, "only {mutants} mutants were tried");
    assert!(
        member_arrays >= 600,
        "only {member_arrays} objects were rewritten as arrays"
    );
}

// ---------------------------------------------------------------------------------------------
// Values taken from the schemas
// ---------------------------------------------------------------------------------------------

/// What the schemas say about values, wherever they say it: every `enum` / `const` string,
/// every numeric bound, every length and item limit and every property name.
#[derive(Default)]
struct SchemaVocabulary {
    strings: BTreeSet<String>,
    bounds: Vec<f64>,
    lengths: BTreeSet<usize>,
    item_counts: BTreeSet<usize>,
    properties: BTreeSet<String>,
}

fn harvest(node: &Value, out: &mut SchemaVocabulary) {
    match node {
        Value::Object(members) => {
            for (keyword, value) in members {
                match keyword.as_str() {
                    "enum" => {
                        let strings = value.as_array().into_iter().flatten();
                        out.strings
                            .extend(strings.filter_map(Value::as_str).map(str::to_owned));
                    }
                    "const" => out.strings.extend(value.as_str().map(str::to_owned)),
                    "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" => {
                        out.bounds.extend(value.as_f64());
                    }
                    "minLength" | "maxLength" => {
                        out.lengths
                            .extend(value.as_u64().and_then(|n| usize::try_from(n).ok()));
                    }
                    "minItems" | "maxItems" | "minProperties" | "maxProperties" => {
                        out.item_counts
                            .extend(value.as_u64().and_then(|n| usize::try_from(n).ok()));
                    }
                    "properties" => {
                        out.properties.extend(
                            value
                                .as_object()
                                .into_iter()
                                .flatten()
                                .map(|(k, _)| k.clone()),
                        );
                    }
                    _ => {}
                }
                harvest(value, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| harvest(item, out)),
        _ => {}
    }
}

/// Up to `limit` distinct values each member name has in the valid examples.
fn member_samples(node: &Value, limit: usize, out: &mut BTreeMap<String, Vec<Value>>) {
    match node {
        Value::Object(members) => {
            for (name, value) in members {
                let samples = out.entry(name.clone()).or_default();
                if samples.len() < limit && !samples.contains(value) {
                    samples.push(value.clone());
                }
                member_samples(value, limit, out);
            }
        }
        Value::Array(items) => items
            .iter()
            .for_each(|item| member_samples(item, limit, out)),
        _ => {}
    }
}

/// The pointer with every array index replaced by `*`: nodes with the same shape.
///
/// The position of a number inside its array is kept as first, last or other, so the three
/// components of a vector and the scalar part of a quaternion (the last one) are all probed.
fn shape_of(document: &Value, pointer: &str) -> String {
    let index = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    let mut shape: Vec<&str> = pointer
        .split('/')
        .map(|t| if index(t) { "*" } else { t })
        .collect();
    if let Some((parent, token)) = pointer.rsplit_once('/') {
        let items = document.pointer(parent).and_then(Value::as_array);
        let is_number = document.pointer(pointer).is_some_and(Value::is_number);
        if let (Some(items), true, Ok(position)) = (items, is_number, token.parse::<usize>()) {
            let place = match position {
                0 => "first",
                p if p + 1 == items.len() => "last",
                _ => "other",
            };
            shape.pop();
            shape.push(place);
        }
    }
    shape.join("/")
}

/// Names of the schemas `name` refers to, directly or not, itself included.
fn schema_closure(schemas: &BTreeMap<String, Value>, name: &str) -> BTreeSet<String> {
    fn references(node: &Value, out: &mut Vec<String>) {
        match node {
            Value::Object(members) => {
                for (keyword, value) in members {
                    let target = value
                        .as_str()
                        .filter(|_| keyword == "$ref")
                        .and_then(|r| r.strip_prefix("urn:starkpel:contracts:v1:"));
                    if let Some(target) = target {
                        out.push(target.split('#').next().unwrap_or(target).to_owned());
                    }
                    references(value, out);
                }
            }
            Value::Array(items) => items.iter().for_each(|item| references(item, out)),
            _ => {}
        }
    }
    let mut closure = BTreeSet::new();
    let mut pending = vec![name.to_owned()];
    while let Some(next) = pending.pop() {
        if let Some(schema) = schemas.get(&next) {
            if closure.insert(next) {
                references(schema, &mut pending);
            }
        }
    }
    closure
}

/// A probe number as JSON: an integer literal when it is one, so that a bound such as 1000 is
/// tried as `1000` and not only as `1000.0`.
fn number_json(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9.0e15 {
        if x >= 0.0 {
            json!(x as u64)
        } else {
            json!(x as i64)
        }
    } else {
        json!(x)
    }
}

/// Rules the DTOs enforce and the schemas do not, as the probe of schema values meets them:
/// `(text of the DTO error, where the rule comes from)`. All but the last one are written in
/// the contracts; the last one is the one numeric limit of this crate (binary32 members).
/// The README repeats this table.
const DECLARED_RULES: &[(&str, &str)] = &[
    ("the norm must not be below 0.5", "common.quaternion"),
    (
        "steps must be in non-decreasing order of t_ms",
        "specs/input-script.md, section 6",
    ),
    (
        "is later than duration_ms",
        "specs/input-script.md, section 6",
    ),
    (
        "must not be later than t_ns",
        "specs/ws-protocol.md, section 3",
    ),
    ("a case is listed twice", "shadow-desired.cases"),
    (
        "a single-occurrence alarm is only emitted as `raised`",
        "specs/mqtt-topics.md, section 8",
    ),
    (
        "is too small for binary32",
        "a positive number below the smallest binary32, where the contract requires more than 0",
    ),
];

struct ProbeDepth {
    /// Use the values of every schema on every example. Otherwise only those of the schema
    /// of the example and of the schemas it refers to.
    every_schema: bool,
    /// Probe every node. Otherwise only the first node of each shape in a file: the items of
    /// an array share their type, so `/hands/0/joints/7/1` adds nothing to
    /// `/hands/0/joints/0/0`.
    every_node: bool,
    /// Substitute the schema strings at every string, not only where a schema string is.
    strings_everywhere: bool,
    /// Relative and absolute offsets applied around every numeric bound.
    relative: &'static [f64],
    absolute: &'static [f64],
    /// Characters used to pad a string up to a length limit.
    pads: &'static [char],
    /// Values of each member name taken from the examples, and generic values, tried when a
    /// member of that name is added to an object.
    samples: usize,
    generic: &'static [&'static str],
}

/// The quick depth runs with the rest of the suite.
const QUICK: ProbeDepth = ProbeDepth {
    every_schema: false,
    every_node: false,
    strings_everywhere: false,
    relative: &[3e-8],
    absolute: &[1.0],
    pads: &['a'],
    samples: 1,
    generic: &["null"],
};

/// The full depth takes minutes; see `schema_values_full`.
const FULL: ProbeDepth = ProbeDepth {
    every_schema: true,
    every_node: true,
    strings_everywhere: true,
    relative: &[1e-9, 3e-8],
    absolute: &[1.0, 1e-9],
    pads: &['a', '0', 'A', '\u{e9}'],
    samples: 4,
    generic: &[
        "null", "0", "1", "\"\"", "\"a\"", "true", "false", "{}", "[]",
    ],
};

/// What the probe found for the examples of one schema.
#[derive(Default)]
struct ProbeOutcome {
    tried: BTreeMap<&'static str, usize>,
    failures: Vec<String>,
    observed: BTreeSet<&'static str>,
}

fn probe_schema(
    schemas: &BTreeMap<String, Value>,
    samples: &BTreeMap<String, Vec<Value>>,
    depth: &ProbeDepth,
    key: &str,
    round_trip: RoundTrip,
) -> ProbeOutcome {
    let ProbeOutcome {
        mut tried,
        mut failures,
        mut observed,
    } = ProbeOutcome::default();
    let around = |limits: &BTreeSet<usize>, largest: usize| -> BTreeSet<usize> {
        limits
            .iter()
            .filter(|limit| **limit <= largest)
            .flat_map(|limit| [limit.saturating_sub(1), *limit, limit + 1])
            .collect()
    };
    let validator = validator_for(schemas, key);
    let name = key.split('#').next().unwrap_or(key);
    let closure = schema_closure(schemas, name);
    let mut vocabulary = SchemaVocabulary::default();
    for (schema_name, schema) in schemas {
        if depth.every_schema || closure.contains(schema_name) {
            harvest(schema, &mut vocabulary);
        }
    }
    let mut numbers = vec![0.5, -0.5, 1e-50, -1e-50, 1e300];
    for bound in &vocabulary.bounds {
        numbers.push(*bound);
        for offset in depth.absolute {
            numbers.extend([bound + offset, bound - offset]);
        }
        for offset in depth.relative {
            numbers.extend([bound * (1.0 + offset), bound * (1.0 - offset)]);
        }
    }
    numbers.retain(|x| x.is_finite());
    numbers.sort_by(f64::total_cmp);
    numbers.dedup();
    let lengths = around(&vocabulary.lengths, 3000);
    let item_counts = around(&vocabulary.item_counts, 4096);
    for file in example_files("valid", key) {
        let document = read_contract_json(&file);
        let mut sites = Vec::new();
        pointers(&document, String::new(), &mut sites);
        let mut shapes = BTreeSet::new();
        for pointer in sites {
            let Some(node) = document.pointer(&pointer) else {
                continue;
            };
            if !depth.every_node && !shapes.insert(shape_of(&document, &pointer)) {
                continue;
            }
            let class = match node {
                Value::String(_) => "strings",
                Value::Number(_) => "numbers",
                Value::Array(_) => "arrays",
                Value::Object(_) => "members",
                _ => continue,
            };
            let mut candidates: Vec<Value> = Vec::new();
            match node {
                Value::String(text) => {
                    if depth.strings_everywhere || vocabulary.strings.contains(text) {
                        let others = vocabulary.strings.iter().filter(|s| *s != text);
                        candidates.extend(others.map(|s| json!(s)));
                    }
                    let count = text.chars().count();
                    for length in &lengths {
                        for pad in depth.pads {
                            let mut resized: String = text.chars().take(*length).collect();
                            resized.extend(std::iter::repeat_n(*pad, length.saturating_sub(count)));
                            if resized != *text {
                                candidates.push(json!(resized));
                            }
                        }
                    }
                }
                Value::Number(_) => candidates.extend(numbers.iter().map(|x| number_json(*x))),
                Value::Array(items) => {
                    if let Some(last) = items.last() {
                        let item_bytes = last.to_string().len();
                        for count in &item_counts {
                            // Keep the mutant below the size of a large message.
                            if *count != items.len() && count * item_bytes <= 400_000 {
                                let mut resized = items.clone();
                                resized.resize(*count, last.clone());
                                candidates.push(Value::Array(resized));
                            }
                        }
                    }
                }
                Value::Object(members) => {
                    for name in &vocabulary.properties {
                        if members.contains_key(name) {
                            continue;
                        }
                        let known = samples.get(name).into_iter().flatten().cloned();
                        let generic = depth.generic.iter().map(|text| {
                            serde_json::from_str(text)
                                .unwrap_or_else(|e| panic!("generic value {text}: {e}"))
                        });
                        for value in known.chain(generic) {
                            let mut more = members.clone();
                            more.insert(name.clone(), value);
                            candidates.push(Value::Object(more));
                        }
                    }
                }
                _ => {}
            }
            for value in candidates {
                let shown = value.to_string().chars().take(100).collect::<String>();
                let Some(mutant) = mutate(&document, &pointer, Change::Replace(value)) else {
                    continue;
                };
                *tried.entry(class).or_default() += 1;
                let schema_accepts = validator.is_valid(&mutant);
                let text = serde_json::to_vec(&mutant).unwrap_or_else(|e| panic!("{file}: {e}"));
                match (schema_accepts, round_trip(&text)) {
                    (false, Ok(_)) => {
                        let declared = LAXER_THAN_SCHEMA.iter().any(|(schema, prefix, _)| {
                            *schema == key && pointer.starts_with(prefix)
                        });
                        if !declared && failures.len() < 40 {
                            failures.push(format!(
                                "the DTO accepts what the schema rejects: {file} {pointer} := {shown}"
                            ));
                        }
                    }
                    (true, Err(error)) => {
                        match DECLARED_RULES
                            .iter()
                            .find(|(needle, _)| error.contains(needle))
                        {
                            Some((needle, _)) => {
                                observed.insert(needle);
                            }
                            None if failures.len() < 40 => failures.push(format!(
                                "only the DTO rejects: {file} {pointer} := {shown}: {error}"
                            )),
                            None => {}
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    ProbeOutcome {
        tried,
        failures,
        observed,
    }
}

/// Substitutes, at every node of every valid example, the values the schemas talk about:
/// each `enum` / `const` string, numbers on and around each bound, strings and arrays on and
/// around each length limit, and each property name as an extra member. The schema and the
/// DTO must give the same verdict, except in the declared places.
///
/// The example-driven mutations above only use values of the example itself, so an enum
/// value, an optional member or a bound that no example uses is never judged by them.
///
/// The schemas are probed in parallel; the outcome does not depend on the order.
fn probe_schema_values(depth: &ProbeDepth) -> BTreeMap<&'static str, usize> {
    let schemas = all_schemas();
    let mut samples = BTreeMap::new();
    for key in dto_table().keys() {
        for file in example_files("valid", key) {
            member_samples(&read_contract_json(&file), depth.samples, &mut samples);
        }
    }
    let table: Vec<(&'static str, RoundTrip)> = dto_table().into_iter().collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    let mut outcomes: Vec<(usize, ProbeOutcome)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((key, round_trip)) = table.get(index) else {
                            break done;
                        };
                        done.push((
                            index,
                            probe_schema(&schemas, &samples, depth, key, *round_trip),
                        ));
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| match handle.join() {
                Ok(done) => done,
                Err(panic) => std::panic::resume_unwind(panic),
            })
            .collect()
    });
    outcomes.sort_by_key(|(index, _)| *index);
    let mut tried: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut failures = Vec::new();
    let mut observed: BTreeSet<&'static str> = BTreeSet::new();
    for (_, outcome) in outcomes {
        for (class, count) in outcome.tried {
            *tried.entry(class).or_default() += count;
        }
        failures.extend(outcome.failures);
        observed.extend(outcome.observed);
    }
    for (needle, origin) in DECLARED_RULES {
        if !observed.contains(needle) {
            failures.push(format!("declared but not observed: `{needle}` ({origin})"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failure(s) in {tried:?} mutants (at most 40 shown):\n{}",
        failures.len(),
        failures.join("\n")
    );
    tried
}

/// Rules that no single schema value reaches (a relation between two members, a date that is
/// not in the calendar), so the two probes above cannot observe them:
/// `(text of the DTO error, where the rule comes from)`. The README repeats this table.
const UNREACHED_RULES: &[(&str, &str)] = &[
    (
        "names a date that does not exist in the calendar",
        "contracts/README.md, section 2, rule 4",
    ),
    (
        "must be later than issued_at",
        "specs/mqtt-topics.md, section 3",
    ),
];

/// The rules of [`UNREACHED_RULES`] are built on purpose from every valid example: each
/// timestamp becomes 30 February, and each expiry becomes the instant of issue. The schema
/// accepts every one of those documents and the DTO refuses it for the declared rule.
#[test]
fn rules_no_schema_value_reaches_are_declared_and_enforced() {
    let schemas = all_schemas();
    let mut observed: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut failures = Vec::new();
    for (key, round_trip) in dto_table() {
        let validator = validator_for(&schemas, key);
        for file in example_files("valid", key) {
            let document = read_contract_json(&file);
            let mut sites = Vec::new();
            pointers(&document, String::new(), &mut sites);
            let mut mutants = Vec::new();
            for pointer in &sites {
                let Some(node) = document.pointer(pointer) else {
                    continue;
                };
                let is_timestamp = node
                    .as_str()
                    .is_some_and(|text| starkpel_core::time::Timestamp::parse(text).is_ok());
                if is_timestamp {
                    let change = Change::Replace(json!("2026-02-30T08:00:00Z"));
                    if let Some(mutant) = mutate(&document, pointer, change) {
                        mutants.push((format!("{pointer} := 30 February"), mutant));
                    }
                }
                if let (Some(issued_at), Some(_)) = (node.get("issued_at"), node.get("expires_at"))
                {
                    let expiry = format!("{pointer}/expires_at");
                    let change = Change::Replace(issued_at.clone());
                    if let Some(mutant) = mutate(&document, &expiry, change) {
                        mutants.push((format!("{expiry} := issued_at"), mutant));
                    }
                }
            }
            for (what, mutant) in mutants {
                if !validator.is_valid(&mutant) {
                    failures.push(format!(
                        "{file} {what}: the schema refuses it, so it is not a rule of the DTO alone"
                    ));
                    continue;
                }
                let text = serde_json::to_vec(&mutant).unwrap_or_else(|e| panic!("{file}: {e}"));
                match round_trip(&text) {
                    Ok(_) => failures.push(format!("{file} {what}: the DTO accepts it")),
                    Err(error) => {
                        match UNREACHED_RULES
                            .iter()
                            .find(|(needle, _)| error.contains(needle))
                        {
                            Some((needle, _)) => *observed.entry(needle).or_default() += 1,
                            None => failures.push(format!(
                                "{file} {what}: refused for an undeclared reason: {error}"
                            )),
                        }
                    }
                }
            }
        }
    }
    for (needle, origin) in UNREACHED_RULES {
        if !observed.contains_key(needle) {
            failures.push(format!("declared but not observed: `{needle}` ({origin})"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failure(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
    println!("documents refused only by the DTO, by rule: {observed:?}");
}

/// How a name is put at one place of a document.
#[derive(Clone, Copy)]
enum NamePlace {
    /// A new member of the object, with this JSON text as its value.
    Member(&'static str),
    /// A new member of the object, with a copy of its first member as the value.
    MemberLikeTheFirst,
    /// A new item of the array.
    Item,
    /// The string itself.
    Text,
}

/// Places whose strings are bounded by a pattern (a member name, a name in a list, a code):
/// `(schema, JSON pointer, how the name is put there)`.
const NAMED_PLACES: &[(&str, &str, NamePlace)] = &[
    ("shadow-desired", "", NamePlace::Member("true")),
    ("mqtt-envelope", "/data", NamePlace::Member("true")),
    ("session-log-record", "/data/attrs", NamePlace::Member("1")),
    ("case-manifest", "/blobs", NamePlace::MemberLikeTheFirst),
    (
        "shadow-reported",
        "/desired_ignored_fields",
        NamePlace::Item,
    ),
    ("command-response", "/detail/code", NamePlace::Text),
];

/// Names around the limits of the patterns of the contracts (48, 64 and 128 characters) and
/// with the characters each pattern allows in one place and refuses in another.
fn boundary_names() -> Vec<String> {
    let mut names = Vec::new();
    for length in [0usize, 1, 2, 47, 48, 49, 50, 63, 64, 65, 66, 127, 128, 129] {
        for fill in ['a', '0', '_', 'A'] {
            names.push(fill.to_string().repeat(length));
            if length > 0 {
                names.push(format!("a{}", fill.to_string().repeat(length - 1)));
            }
        }
    }
    for odd in [
        "a-b", "a.b", "a b", "a\n", "\na", "A", "aB", "\u{e9}", "a\u{e9}", "9a", "_a", "a__b",
        "a/b", "a+b", "a#",
    ] {
        names.push(odd.to_owned());
    }
    names
}

/// A name at the limit of its pattern is judged as the schema judges it. Neither probe builds
/// these: they take member names and strings from the schemas and the examples, never at the
/// length a pattern allows.
#[test]
fn names_at_the_limit_of_their_pattern_are_judged_like_the_schema_judges_them() {
    let schemas = all_schemas();
    let table = dto_table();
    let names = boundary_names();
    let mut failures = Vec::new();
    let mut judged = 0usize;
    for (key, pointer, place) in NAMED_PLACES {
        let round_trip = table
            .get(key)
            .unwrap_or_else(|| panic!("`{key}` has no DTO in the table"));
        let validator = validator_for(&schemas, key);
        let (mut accepted, mut refused) = (0usize, 0usize);
        for file in example_files("valid", key) {
            let document = read_contract_json(&file);
            let Some(target) = document.pointer(pointer) else {
                continue;
            };
            for name in &names {
                let mut mutant = document.clone();
                let node = mutant
                    .pointer_mut(pointer)
                    .expect("the pointer was just found");
                match (place, &mut *node, target) {
                    (NamePlace::Member(value), Value::Object(members), _) => {
                        if members.contains_key(name) {
                            continue;
                        }
                        let value = serde_json::from_str(value).expect("JSON text");
                        members.insert(name.clone(), value);
                    }
                    (NamePlace::MemberLikeTheFirst, Value::Object(members), _) => {
                        let Some(first) = members.values().next().cloned() else {
                            continue;
                        };
                        if members.contains_key(name) {
                            continue;
                        }
                        members.insert(name.clone(), first);
                    }
                    (NamePlace::Item, Value::Array(items), _) => {
                        if items.iter().any(|item| item == name) {
                            continue;
                        }
                        items.push(json!(name));
                    }
                    (NamePlace::Text, Value::String(text), _) => text.clone_from(name),
                    _ => continue,
                }
                judged += 1;
                let by_schema = validator.is_valid(&mutant);
                let text = serde_json::to_vec(&mutant).unwrap_or_else(|e| panic!("{file}: {e}"));
                let by_dto = round_trip(&text);
                if by_schema {
                    accepted += 1;
                } else {
                    refused += 1;
                }
                if by_schema != by_dto.is_ok() {
                    failures.push(format!(
                        "{file} {pointer} name {name:?}: the schema {} it and the DTO {}",
                        if by_schema { "accepts" } else { "refuses" },
                        match by_dto {
                            Ok(_) => "accepts it".to_owned(),
                            Err(error) => format!("refuses it ({error})"),
                        }
                    ));
                }
            }
        }
        if accepted == 0 || refused == 0 {
            failures.push(format!(
                "{key} {pointer}: {accepted} names accepted and {refused} refused by the schema; \
                 the place is not in the examples or the names do not reach its limit"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failure(s) (at most 40 shown):\n{}",
        failures.len(),
        failures[..failures.len().min(40)].join("\n")
    );
    println!("{judged} names judged at {} places", NAMED_PLACES.len());
}

#[test]
fn schema_values_are_judged_like_the_schema_judges_them() {
    let tried = probe_schema_values(&QUICK);
    let total: usize = tried.values().sum();
    println!("{total} mutants built from schema values: {tried:?}");
    for class in ["strings", "numbers", "arrays", "members"] {
        let count = tried.get(class).copied().unwrap_or(0);
        assert!(count >= 1_000, "only {count} mutants of {class} were tried");
    }
}

/// The same probe with every schema string at every string, more offsets, more padding
/// characters and more member values. Run on request:
/// `cargo test -p starkpel-core --release --test contract_conformance schema_values_full -- --ignored --nocapture`
#[test]
#[ignore = "takes minutes; run on request"]
fn schema_values_full() {
    let tried = probe_schema_values(&FULL);
    let total: usize = tried.values().sum();
    println!("{total} mutants built from schema values: {tried:?}");
    assert!(total >= 2_000_000, "only {total} mutants were tried");
}
