//! Tables and cases of the specifications that the other tests reach only in part: the MQTT
//! wildcard examples, the OTA state table, the classification of the receiver rules, the
//! member limit of the desired state and keyframes of a script that share their time.

mod common;

use serde_json::{json, Value};
use starkpel_core::ids::{DeviceId, TenantId};
use starkpel_core::input_script::{CompiledScript, InputScript};
use starkpel_core::mqtt::{
    self, filter_matches, CommandRejectCode, DesiredError, DesiredErrorCode, DiscardReason,
    OtaState, Received, Rejection, Topics,
};
use starkpel_core::Validate;

fn example(relative: &str) -> Value {
    common::read_contract_json(&format!("examples/valid/{relative}"))
}

fn topic_of(envelope: &Value, suffix: &str) -> String {
    format!(
        "starkpel/v1/{}/devices/{}/{suffix}",
        envelope["tenant_id"].as_str().unwrap(),
        envelope["device_id"].as_str().unwrap()
    )
}

fn bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap()
}

fn discard_reason(r: Result<Received, Rejection>) -> DiscardReason {
    match r {
        Err(Rejection::Discard { reason, .. }) => reason,
        other => panic!("expected a discard, got {other:?}"),
    }
}

#[test]
fn mqtt_wildcards_follow_the_examples_of_mqtt_311() {
    let cases: &[(&str, &str, bool)] = &[
        ("sport/tennis/player1/#", "sport/tennis/player1", true),
        (
            "sport/tennis/player1/#",
            "sport/tennis/player1/ranking",
            true,
        ),
        (
            "sport/tennis/player1/#",
            "sport/tennis/player1/score/wimbledon",
            true,
        ),
        ("sport/#", "sport", true),
        ("#", "sport/tennis", true),
        ("sport/tennis#", "sport/tennis", false),
        ("sport/tennis/#/ranking", "sport/tennis/x/ranking", false),
        ("sport/tennis/+", "sport/tennis/player1", true),
        ("sport/tennis/+", "sport/tennis/player1/ranking", false),
        ("sport/+", "sport", false),
        ("sport/+", "sport/", true),
        ("+/+", "/finance", true),
        ("/+", "/finance", true),
        ("+", "/finance", false),
        ("sport+", "sport", false),
        ("#", "$SYS/broker", false),
        ("+/monitor/Clients", "$SYS/monitor/Clients", false),
        ("$SYS/#", "$SYS/broker", true),
        ("$SYS/monitor/+", "$SYS/monitor/Clients", true),
        ("a/b", "a/b/", false),
        ("a/b/", "a/b", false),
    ];
    for (filter, topic, expected) in cases {
        assert_eq!(
            filter_matches(filter, topic),
            *expected,
            "{filter} vs {topic}"
        );
    }
}

#[test]
fn ota_transitions_are_exactly_the_table_of_section_10() {
    use OtaState as S;
    let allowed: &[(S, S)] = &[
        (S::Idle, S::Downloading),
        (S::Downloading, S::Verifying),
        (S::Downloading, S::Failed),
        (S::Verifying, S::Staged),
        (S::Verifying, S::Failed),
        (S::Staged, S::Applying),
        (S::Applying, S::Confirming),
        (S::Applying, S::RolledBack),
        (S::Confirming, S::Idle),
        (S::Confirming, S::RolledBack),
        (S::Failed, S::Downloading),
        (S::RolledBack, S::Downloading),
    ];
    for &from in S::ALL {
        for &to in S::ALL {
            assert_eq!(
                from.can_transition_to(to),
                allowed.contains(&(from, to)),
                "{from} -> {to}"
            );
        }
    }
}

#[test]
fn receiver_classifies_like_section_3() {
    let desired = example("mqtt-envelope/state-desired.json");
    let desired_topic = topic_of(&desired, "state/desired");
    assert!(matches!(
        mqtt::receive(&desired_topic, &bytes(&desired)),
        Ok(Received::Message(_))
    ));

    // Rule 2: an unknown major version of the desired state is discarded, not reported.
    let mut v = desired.clone();
    v["schema"] = json!("shadow-desired/2");
    assert_eq!(
        discard_reason(mqtt::receive(&desired_topic, &bytes(&v))),
        DiscardReason::UnexpectedSchema
    );
    // Rule 3 on the desired topic: discarded, not reported.
    let mut v = desired.clone();
    v["device_id"] = json!("table-9999");
    assert_eq!(
        discard_reason(mqtt::receive(&desired_topic, &bytes(&v))),
        DiscardReason::IdentityMismatch
    );
    // Data that does not validate: reported with its version.
    let mut v = desired.clone();
    v["data"]["version"] = json!(7);
    v["data"]["sim"]["quality"] = json!("ultra");
    match mqtt::receive(&desired_topic, &bytes(&v)) {
        Err(Rejection::DesiredInvalid { version, .. }) => assert_eq!(version, 7),
        other => panic!("{other:?}"),
    }
    // Version written as 7.0 is still read as 7.
    v["data"]["version"] = json!(7.0);
    match mqtt::receive(&desired_topic, &bytes(&v)) {
        Err(Rejection::DesiredInvalid { version, .. }) => assert_eq!(version, 7),
        other => panic!("{other:?}"),
    }
    // Unreadable version: 0. A number beyond 2^53 - 1 is not a version of the contract
    // either, and reporting it would make `reported.desired_error` itself invalid.
    for (written, expected) in [
        (json!("7"), 0),
        (json!(-7), 0),
        (json!(7.5), 0),
        (json!(9_007_199_254_740_992u64), 0),
        (json!(9_007_199_254_740_991u64), 9_007_199_254_740_991),
    ] {
        v["data"]["version"] = written.clone();
        match mqtt::receive(&desired_topic, &bytes(&v)) {
            Err(Rejection::DesiredInvalid { version, message }) => {
                assert_eq!(version, expected, "{written}");
                let report = DesiredError::new(version, DesiredErrorCode::InvalidMessage, &message);
                assert_eq!(report.validate(), Ok(()), "{written}");
            }
            other => panic!("{written}: {other:?}"),
        }
    }

    // Empty payloads: deletion only on retained topics.
    assert_eq!(
        mqtt::receive(&desired_topic, b""),
        Ok(Received::RetainedDeletion)
    );
    assert_eq!(
        mqtt::receive(&topic_of(&desired, "presence"), b""),
        Ok(Received::RetainedDeletion)
    );
    assert_eq!(
        discard_reason(mqtt::receive(&topic_of(&desired, "events"), b"")),
        DiscardReason::InvalidJson
    );
    assert_eq!(
        discard_reason(mqtt::receive(
            &topic_of(&desired, "cmd/req/f8eb0615-4293-4eaf-8031-5c6d7e8f9001"),
            b""
        )),
        DiscardReason::InvalidJson
    );

    // Command requests.
    let request = example("mqtt-envelope/command-request-start-ota.json");
    let cmd_id = request["data"]["cmd_id"].as_str().unwrap().to_owned();
    let request_topic = topic_of(&request, &format!("cmd/req/{cmd_id}"));
    assert!(matches!(
        mqtt::receive(&request_topic, &bytes(&request)),
        Ok(Received::Message(_))
    ));
    let rejected = |v: &Value| match mqtt::receive(&request_topic, &bytes(v)) {
        Err(Rejection::CommandRejected {
            code, cmd_id: id, ..
        }) => {
            assert_eq!(id.to_string(), cmd_id);
            code
        }
        other => panic!("expected a rejected command, got {other:?}"),
    };
    let mut v = request.clone();
    v["data"]["name"] = json!("reboot");
    assert_eq!(rejected(&v), CommandRejectCode::UnknownCommand);
    let mut v = request.clone();
    v["data"]["name"] = json!("ping");
    assert_eq!(rejected(&v), CommandRejectCode::InvalidParams);
    let mut v = request.clone();
    v["data"]["surprise"] = json!(1);
    assert_eq!(rejected(&v), CommandRejectCode::InvalidParams);
    let mut v = request.clone();
    v["data"]["expires_at"] = v["data"]["issued_at"].clone();
    assert_eq!(rejected(&v), CommandRejectCode::InvalidParams);
    // Envelope members other than data invalid: nobody to answer.
    let mut v = request.clone();
    v["data"]["name"] = json!("reboot");
    v["seq"] = json!(-1);
    assert_eq!(
        discard_reason(mqtt::receive(&request_topic, &bytes(&v))),
        DiscardReason::InvalidEnvelope
    );
    let mut v = request.clone();
    v["data"]["name"] = json!("reboot");
    v["extra"] = json!(true);
    assert_eq!(
        discard_reason(mqtt::receive(&request_topic, &bytes(&v))),
        DiscardReason::InvalidEnvelope
    );
    // data.cmd_id not the topic level, whether data is valid or not.
    let other_topic = topic_of(&request, "cmd/req/00000000-0000-4000-8000-000000000000");
    assert_eq!(
        discard_reason(mqtt::receive(&other_topic, &bytes(&request))),
        DiscardReason::CommandIdMismatch
    );
    let mut v = request.clone();
    v["data"]["name"] = json!("reboot");
    assert_eq!(
        discard_reason(mqtt::receive(&other_topic, &bytes(&v))),
        DiscardReason::CommandIdMismatch
    );
    let mut v = request.clone();
    v["data"]["cmd_id"] = json!(cmd_id.to_uppercase());
    assert_eq!(
        discard_reason(mqtt::receive(&request_topic, &bytes(&v))),
        DiscardReason::CommandIdMismatch
    );
}

#[test]
fn payload_limit_is_inclusive_and_topics_receive_filters_direction() {
    let desired = example("mqtt-envelope/state-desired.json");
    let topic = topic_of(&desired, "state/desired");
    let mut payload = bytes(&desired);
    payload.resize(mqtt::MAX_PAYLOAD_BYTES, b' ');
    assert!(matches!(
        mqtt::receive(&topic, &payload),
        Ok(Received::Message(_))
    ));
    payload.push(b' ');
    assert_eq!(
        discard_reason(mqtt::receive(&topic, &payload)),
        DiscardReason::PayloadTooLarge
    );

    let tenant = TenantId::new(desired["tenant_id"].as_str().unwrap()).unwrap();
    let device = DeviceId::new(desired["device_id"].as_str().unwrap()).unwrap();
    let topics = Topics::new(tenant.clone(), device);
    assert!(matches!(
        topics.receive(&topic, &bytes(&desired)),
        Ok(Received::Message(_))
    ));
    let event = example("mqtt-envelope/event-session-started.json");
    assert_eq!(
        discard_reason(topics.receive(&topic_of(&event, "events"), &bytes(&event))),
        DiscardReason::UnexpectedTopic
    );
    let other = Topics::new(tenant, DeviceId::new("table-9999").unwrap());
    assert_eq!(
        discard_reason(other.receive(&topic, &bytes(&desired))),
        DiscardReason::UnexpectedTopic
    );
    assert_eq!(
        discard_reason(topics.receive("starkpel/v1/x/devices/y/state/desired/", b"{}")),
        DiscardReason::Topic
    );
}

#[test]
fn desired_state_has_at_most_32_top_level_members() {
    let desired = example("mqtt-envelope/state-desired.json");
    let topic = topic_of(&desired, "state/desired");
    for (extra, ok) in [(24usize, true), (25, false)] {
        let mut v = desired.clone();
        for i in 0..extra {
            v["data"][format!("ext_{i:02}")] = json!(i);
        }
        let outcome = mqtt::receive(&topic, &bytes(&v));
        assert_eq!(
            matches!(outcome, Ok(Received::Message(_))),
            ok,
            "{extra}: {outcome:?}"
        );
    }
}

fn compile(steps: Value) -> CompiledScript {
    let script = json!({
        "script_format": 1,
        "name": "same-time-keyframes",
        "description": "",
        "hand_frame_rate_hz": 20,
        "duration_ms": 200,
        "steps": steps,
    });
    let script: InputScript = starkpel_core::decode(&bytes(&script)).unwrap();
    CompiledScript::new(&script, 1000).unwrap()
}

fn pose(t: u32, kind: &str, x: f64, interpolation: &str) -> Value {
    json!({"action": "hand_pose", "t_ms": t, "hand": "right", "pose": kind,
           "position": [x, 1.0, 0.0], "interpolation": interpolation})
}

#[test]
fn same_time_keyframes_last_one_wins_also_for_the_interpolation() {
    // B (linear) and C (step) at the same time: C wins, so the hand holds A until 100 ms.
    let script = compile(json!([
        pose(0, "open", 0.0, "step"),
        pose(100, "pinch", 0.1, "linear"),
        pose(100, "fist", 0.2, "step"),
    ]));
    let a = serde_json::to_value(script.hands_at_frame(0)).unwrap();
    assert_eq!(serde_json::to_value(script.hands_at_frame(1)).unwrap(), a);
    let c = serde_json::to_value(script.hands_at_frame(2)).unwrap();
    assert_ne!(c, a);
    assert_eq!(serde_json::to_value(script.hands_at_frame(3)).unwrap(), c);

    // The reverse: C (linear) wins over B (step), so frame 1 is a blend.
    let script = compile(json!([
        pose(0, "open", 0.0, "step"),
        pose(100, "pinch", 0.1, "step"),
        pose(100, "fist", 0.2, "linear"),
    ]));
    let a = serde_json::to_value(script.hands_at_frame(0)).unwrap();
    let mid = serde_json::to_value(script.hands_at_frame(1)).unwrap();
    let c = serde_json::to_value(script.hands_at_frame(2)).unwrap();
    assert_ne!(mid, a);
    assert_ne!(mid, c);

    // A keyframe right after a removal at the same time appears without interpolation, and
    // before the removal the hand holds A.
    let script = compile(json!([
        pose(0, "open", 0.0, "step"),
        {"action": "hand_remove", "t_ms": 100, "hand": "right"},
        pose(100, "fist", 0.2, "linear"),
    ]));
    let a = serde_json::to_value(script.hands_at_frame(0)).unwrap();
    assert_eq!(serde_json::to_value(script.hands_at_frame(1)).unwrap(), a);
    assert_eq!(script.hands_at_frame(2).len(), 1);
    assert_eq!(
        serde_json::to_value(script.hands_at_frame(2)).unwrap(),
        serde_json::to_value(script.hands_at_frame(4)).unwrap()
    );
    // Frame 4 is at 200 ms = duration_ms: included; frame 5 is not.
    assert_eq!(script.frame_count(), 5);
    assert!(script.hand_frame(5, 0).is_none());
}
