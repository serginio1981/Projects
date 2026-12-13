//! Identifier, version, digest and timestamp types accept exactly the strings their contract
//! pattern accepts.
//!
//! The patterns are read from `contracts/jsonschema/` and judged by the `jsonschema` crate;
//! the candidates are generated with a fixed seed around valid strings and around the length
//! limits. The one declared difference is a timestamp whose date is not in the calendar
//! (`contracts/README.md`, section 2, rule 4).

mod common;

use common::read_contract_json;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use serde_json::{json, Value};
use starkpel_core::crypto::Sha256Hex;
use starkpel_core::ids::{
    CanonicalUuid, CaseId, DeviceId, KeyId, Semver, Slug, TargetTriple, TenantId, UserId,
};
use starkpel_core::time::Timestamp;

/// Characters substituted and inserted: the ones the patterns allow in some type and refuse
/// in another, the MQTT wildcards and separators, controls, and non-ASCII look-alikes.
const HOSTILE: &[char] = &[
    'a', 'z', 'A', 'Z', 'f', 'g', 'T', 'e', 'E', '0', '9', '_', '-', '.', ':', '|', '+', '/', '#',
    '$', '*', '%', ' ', '\n', '\r', '\t', '\0', '\u{e9}', '\u{ff10}', '\u{661}',
];

/// Lengths around every limit of the patterns (36, 64, 65, 128).
const LENGTHS: &[usize] = &[
    0, 1, 2, 35, 36, 37, 62, 63, 64, 65, 66, 126, 127, 128, 129, 130,
];

fn validator(schema: &Value) -> jsonschema::Validator {
    let mut schema = schema.clone();
    assert!(
        schema.get("pattern").is_some(),
        "the contract no longer has a pattern here: {schema}"
    );
    schema["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
    jsonschema::validator_for(&schema).unwrap_or_else(|e| panic!("schema does not compile: {e}"))
}

fn common_definition(name: &str) -> jsonschema::Validator {
    validator(&read_contract_json("jsonschema/common.schema.json")["$defs"][name])
}

fn candidates(rng: &mut ChaCha8Rng, seeds: &[&str]) -> Vec<String> {
    let hostile = |rng: &mut ChaCha8Rng| HOSTILE[rng.gen_range(0..HOSTILE.len())];
    let mut out = Vec::new();
    for seed in seeds {
        out.push((*seed).to_owned());
        for (before, after) in [("", "\n"), ("\n", ""), (" ", ""), ("", " "), ("", "\r\n")] {
            out.push(format!("{before}{seed}{after}"));
        }
        let chars: Vec<char> = seed.chars().collect();
        for _ in 0..400 {
            let mut edited = chars.clone();
            match rng.gen_range(0..4) {
                0 if !edited.is_empty() => {
                    let at = rng.gen_range(0..edited.len());
                    edited[at] = hostile(rng);
                }
                1 => {
                    let at = rng.gen_range(0..=edited.len());
                    edited.insert(at, hostile(rng));
                }
                2 if !edited.is_empty() => {
                    let at = rng.gen_range(0..edited.len());
                    edited.remove(at);
                }
                _ => {
                    for _ in 0..rng.gen_range(0..4) {
                        edited.push(hostile(rng));
                    }
                }
            }
            out.push(edited.into_iter().collect());
        }
    }
    for &length in LENGTHS {
        for fill in ['a', '0', 'A', 'f', '-', '.'] {
            out.push(fill.to_string().repeat(length));
        }
        for _ in 0..40 {
            // Mostly characters every pattern allows, so that a long string tests the limit.
            out.push(
                (0..length)
                    .map(|_| {
                        if rng.gen_bool(0.97) {
                            ['a', 'b', 'f', '0', '9'][rng.gen_range(0..5)]
                        } else {
                            hostile(rng)
                        }
                    })
                    .collect(),
            );
        }
    }
    out
}

struct Tally {
    compared: usize,
    valid: usize,
    differences: Vec<String>,
}

/// Compares a type with its pattern. `declared` says whether a string the pattern accepts and
/// the type refuses is a declared rule.
fn compare(
    tally: &mut Tally,
    name: &str,
    pattern: &jsonschema::Validator,
    accepts: impl Fn(&str) -> bool,
    declared: impl Fn(&str) -> bool,
    seeds: &[&str],
) {
    let mut rng = ChaCha8Rng::seed_from_u64(0x1d5_0001);
    let strings = candidates(&mut rng, seeds);
    let mut valid = 0usize;
    for seed in seeds {
        assert!(
            pattern.is_valid(&json!(seed)) && accepts(seed),
            "{name}: the seed {seed:?} must be valid for the pattern and for the type"
        );
    }
    for text in &strings {
        let by_pattern = pattern.is_valid(&json!(text));
        let by_type = accepts(text);
        valid += usize::from(by_pattern);
        if by_pattern != by_type && !(by_pattern && declared(text)) {
            tally.differences.push(format!(
                "{name}: {text:?} is {} for the contract pattern and {} for the type",
                if by_pattern { "valid" } else { "invalid" },
                if by_type { "accepted" } else { "refused" },
            ));
        }
    }
    assert!(
        valid >= 30 && strings.len() - valid >= 30,
        "{name}: {valid} of {} candidates are valid; the comparison would prove little",
        strings.len()
    );
    tally.compared += strings.len();
    tally.valid += valid;
}

/// True for a timestamp of the right shape whose day does not exist in its month.
fn date_is_not_in_the_calendar(text: &str) -> bool {
    let number =
        |range: std::ops::Range<usize>| text.get(range).and_then(|t| t.parse::<u32>().ok());
    let (Some(year), Some(month), Some(day)) = (number(0..4), number(5..7), number(8..10)) else {
        return false;
    };
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    day > days
}

#[test]
fn types_accept_exactly_what_the_contract_patterns_accept() {
    let never = |_: &str| false;
    let mut tally = Tally {
        compared: 0,
        valid: 0,
        differences: Vec::new(),
    };
    let topic_id = common_definition("topic_id");
    compare(
        &mut tally,
        "TenantId",
        &topic_id,
        |s| TenantId::new(s).is_ok(),
        never,
        &["tenant-a", "T_1", "0"],
    );
    compare(
        &mut tally,
        "DeviceId",
        &topic_id,
        |s| DeviceId::new(s).is_ok(),
        never,
        &["mesa-01", "D"],
    );
    compare(
        &mut tally,
        "UserId",
        &common_definition("user_id"),
        |s| UserId::new(s).is_ok(),
        never,
        &["u:1|a.b-c", "user_7"],
    );
    compare(
        &mut tally,
        "KeyId",
        &common_definition("key_id"),
        |s| KeyId::new(s).is_ok(),
        never,
        &["tenant-a:bundle.2026", "k"],
    );
    compare(
        &mut tally,
        "Slug",
        &common_definition("slug"),
        |s| Slug::new(s).is_ok(),
        never,
        &["sim.script", "a_b-c.d", "0"],
    );
    let uuid = common_definition("uuid");
    let uuid_seeds = [
        "0b7f3c5e-8a1d-4c2b-9e6f-1a2b3c4d5e6f",
        "00000000-0000-0000-0000-000000000000",
    ];
    compare(
        &mut tally,
        "CanonicalUuid",
        &uuid,
        |s| CanonicalUuid::parse(s).is_ok(),
        never,
        &uuid_seeds,
    );
    compare(
        &mut tally,
        "CaseId",
        &uuid,
        |s| CaseId::parse(s).is_ok(),
        never,
        &uuid_seeds,
    );
    compare(
        &mut tally,
        "Sha256Hex",
        &common_definition("sha256_hex"),
        |s| Sha256Hex::parse(s).is_ok(),
        never,
        &["e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"],
    );
    compare(
        &mut tally,
        "Semver",
        &common_definition("semver"),
        |s| Semver::parse(s).is_ok(),
        never,
        &[
            "1.2.3",
            "0.0.0",
            "1.0.0-alpha.1+build.5",
            "10.20.30-rc.1",
            "1.0.0-0.3.7",
            "1.0.0-01",
            "1.0.0+20130313144700",
            // Numbers above u64: the pattern bounds the text, not each number.
            "18446744073709551615.0.0",
            "18446744073709551616.0.0",
            "99999999999999999999.0.99999999999999999999",
            "1.0.0-99999999999999999999999999999999999999999999999999999",
        ],
    );
    compare(
        &mut tally,
        "Timestamp",
        &common_definition("rfc3339_utc"),
        |s| Timestamp::parse(s).is_ok(),
        date_is_not_in_the_calendar,
        &[
            "2026-03-04T10:11:12Z",
            "2026-03-04T10:11:12.5Z",
            "2026-03-04T10:11:12.123456789Z",
            "2024-02-29T23:59:59Z",
            "2026-12-31T23:59:59.999999999Z",
            "0000-01-01T00:00:00Z",
            "9999-12-31T23:59:59Z",
        ],
    );
    compare(
        &mut tally,
        "TargetTriple",
        &validator(
            &read_contract_json("jsonschema/ota-manifest.schema.json")["properties"]["target"],
        ),
        |s| TargetTriple::new(s).is_ok(),
        never,
        &[
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "thumbv7em-none-eabihf",
            "a-b",
            "a-b-c-d-e",
            "a_0-b.c",
        ],
    );
    println!(
        "{} strings compared with the contract patterns, {} of them valid",
        tally.compared, tally.valid
    );
    assert!(
        tally.differences.is_empty(),
        "{} differences, the first ones:\n{}",
        tally.differences.len(),
        tally.differences[..tally.differences.len().min(40)].join("\n")
    );
}

#[test]
fn the_calendar_rule_is_the_only_declared_difference_and_it_is_real() {
    let pattern = common_definition("rfc3339_utc");
    for text in [
        "2026-02-30T08:00:00Z",
        "2025-02-29T08:00:00Z",
        "2026-04-31T08:00:00Z",
        "2100-02-29T00:00:00Z",
    ] {
        assert!(pattern.is_valid(&json!(text)), "{text}");
        assert!(date_is_not_in_the_calendar(text), "{text}");
        assert!(Timestamp::parse(text).is_err(), "{text}");
    }
    for text in [
        "2024-02-29T08:00:00Z",
        "2000-02-29T00:00:00Z",
        "2026-01-31T00:00:00Z",
    ] {
        assert!(!date_is_not_in_the_calendar(text), "{text}");
        assert!(Timestamp::parse(text).is_ok(), "{text}");
    }
}
