//! Reference scenario, in process: a signed test bundle with a block mesh, an input script
//! that presses the clutch, pinches and retracts, switches to resect and traces a stroke.
use std::sync::Arc;

use crate::common::*;
use glam::Vec3;
use serde_json::json;
use starkpel_core::common::{CommandStatus, MeasurementKind, Mode, Tool};
use starkpel_core::input_script::InputScript;
use starkpel_core::session_log::{parse_record, verify_log_bytes, LogBody, Verdict};
use starkpel_core::time::{ManualClock, MonoNs};
use starkpel_core::ws::WsEvent;
use starkpel_runtime::{
    replay, Engine, MemoryOutput, MemorySinkFactory, Runner, ScriptInput, SessionRecorder,
};

fn v(p: Vec3) -> serde_json::Value {
    json!([p.x, p.y, p.z])
}

/// The scenario script. The retraction happens 15 mm to the side of the resection.
pub fn scenario_script() -> InputScript {
    let r = HAND_RESECT;
    let g = HAND_RESECT + Vec3::new(-0.015, 0.0, 0.0);
    let g2 = g + Vec3::new(0.0, 0.0, 0.02);
    let s2 = r + Vec3::new(0.012, 0.0, 0.0);
    let doc = json!({
        "script_format": 1,
        "name": "retract-then-resect",
        "description": "Pinch and retract, then resect a short stroke.",
        "hand_frame_rate_hz": 60,
        "duration_ms": 9000,
        "steps": [
            {"t_ms": 0, "action": "open_session", "operator_index": 0},
            {"t_ms": 0, "action": "peripheral", "connected": true, "clutch": false, "stop": false},
            {"t_ms": 50, "action": "command", "command": {"name": "set_mode", "params": {"mode": "rehearsal"}}},
            {"t_ms": 100, "action": "command", "command": {"name": "set_tool", "params": {"tool": "retract"}}},
            {"t_ms": 200, "action": "hand_pose", "hand": "right", "pose": "point", "position": v(g), "interpolation": "step"},
            {"t_ms": 900, "action": "hand_pose", "hand": "right", "pose": "point", "position": v(g), "interpolation": "linear"},
            {"t_ms": 1000, "action": "peripheral", "clutch": true},
            {"t_ms": 1600, "action": "hand_pose", "hand": "right", "pose": "pinch", "position": v(g), "interpolation": "linear"},
            {"t_ms": 2600, "action": "hand_pose", "hand": "right", "pose": "pinch", "position": v(g2), "interpolation": "smoothstep"},
            {"t_ms": 3000, "action": "hand_pose", "hand": "right", "pose": "point", "position": v(g2), "interpolation": "linear"},
            {"t_ms": 3200, "action": "peripheral", "clutch": false},
            {"t_ms": 3300, "action": "command", "command": {"name": "set_tool", "params": {"tool": "resect"}}},
            {"t_ms": 3900, "action": "hand_pose", "hand": "right", "pose": "point", "position": v(r), "interpolation": "smoothstep"},
            {"t_ms": 4000, "action": "command", "command": {"name": "arm_tool", "params": {"tool": "resect"}}},
            {"t_ms": 4100, "action": "peripheral", "clutch": true},
            {"t_ms": 4700, "action": "hand_pose", "hand": "right", "pose": "pinch", "position": v(r), "interpolation": "linear"},
            {"t_ms": 5900, "action": "hand_pose", "hand": "right", "pose": "pinch", "position": v(s2), "interpolation": "smoothstep"},
            {"t_ms": 6500, "action": "hand_pose", "hand": "right", "pose": "point", "position": v(s2), "interpolation": "linear"},
            {"t_ms": 6800, "action": "peripheral", "clutch": false},
            {"t_ms": 7000, "action": "hand_remove", "hand": "right"},
            {"t_ms": 8500, "action": "command", "command": {"name": "end_session", "params": {}}}
        ]
    });
    serde_json::from_value(doc).expect("script")
}

pub struct Run {
    pub outputs: Vec<starkpel_runtime::TickOutputs>,
    pub log: Vec<u8>,
    pub engine_removed_mm3: f64,
}

pub fn run_scenario(tc: &TestCase) -> Run {
    let engine = engine_with_case(tc);
    let clock = Arc::new(ManualClock::new(MonoNs(1_000_000_000)));
    let script = ScriptInput::new(
        &scenario_script(),
        120,
        1_000_000_000,
        &tc.case.case_ref(),
        &permit().authorized_users,
    )
    .expect("script compiles");
    let output = MemoryOutput::default();
    let sinks = MemorySinkFactory::default();
    let recorder = SessionRecorder::new(Box::new(sinks.clone()), &config().recording);
    let mut runner = Runner::new(
        engine,
        Box::new(script),
        Box::new(output.clone()),
        Some(recorder),
        clock.clone(),
    );
    for _ in 0..(9 * 120 + 10) {
        runner.step();
        clock.advance_nanos(TICK_NS);
    }
    runner.close().expect("recorder closes");
    Run {
        outputs: output.snapshot(),
        log: sinks.bytes(0).expect("one session log"),
        engine_removed_mm3: runner.engine().removed_volume_mm3(),
    }
}

#[test]
fn reference_scenario_retract_then_resect() {
    let tc = slab_case("e2e");
    let run = run_scenario(&tc);
    let ws = validator("ws-server-message");
    let (frames, events) = assert_ws_valid(&ws, &run.outputs);
    assert!(frames > 500, "frames {frames}");
    assert!(events > 10, "events {events}");

    // Every command applied.
    let results: Vec<_> = run
        .outputs
        .iter()
        .flat_map(|o| o.events.iter())
        .filter_map(|e| match e {
            WsEvent::CommandResult(r) => Some((r.name, r.status, r.reason)),
            _ => None,
        })
        .collect();
    assert!(
        results.iter().all(|(_, s, _)| *s == CommandStatus::Applied),
        "{results:?}"
    );

    // The grab happened (grab_count > 0 at some frame), and the resection removed tissue.
    let frames: Vec<_> = run
        .outputs
        .iter()
        .filter_map(|o| o.frame.as_ref())
        .collect();
    assert!(
        frames.iter().any(|f| f.scene_state.sim.grab_count > 0),
        "no grab"
    );
    let last_in_session = frames
        .iter()
        .rev()
        .find(|f| f.scene_state.session.session_id.is_some())
        .expect("frames in session");
    let s = &last_in_session.scene_state;
    assert_eq!(s.mode, Mode::Rehearsal);
    assert_eq!(s.tool, Tool::Resect);
    let removed = s.sim.removed_volume_mm3;
    assert!(removed > 0.0, "nothing removed");
    // Coherent with the stroke: capsule of radius 3 mm and length <= 6 mm (motion scale 0.5
    // of 12 mm) has at most pi r^2 (L + 4r/3) = 28.3 * 10 = 283 mm3; tetrahedra are removed
    // whole, so allow one layer of 5 x 5 x 3 mm cells around it.
    assert!(removed < 283.0 + 600.0, "removed {removed} mm3");
    assert!((removed - run.engine_removed_mm3).abs() < 1e-6);
    // Measurements: the removed-volume measurement follows the removal.
    let vol = s
        .measurements
        .iter()
        .find(|m| m.kind == MeasurementKind::Volume)
        .expect("volume measurement");
    assert!((vol.value - removed).abs() < 1e-6);

    // The log: complete chain, every line valid against the schema, a session_end.
    let report = verify_log_bytes(&run.log);
    assert_eq!(report.verdict, Verdict::Complete, "{report:?}");
    let record_validator = validator("session-log-record");
    let mut kinds = std::collections::BTreeSet::new();
    for line in run.log.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let doc: serde_json::Value = serde_json::from_slice(line).unwrap();
        let errors = schema_errors(&record_validator, &doc);
        assert!(errors.is_empty(), "{errors:?}\n{doc}");
        kinds.insert(parse_record(line).unwrap().body.kind());
    }
    use starkpel_core::session_log::RecordKind as K;
    for k in [
        K::SessionStart,
        K::InputPeripheral,
        K::InputHands,
        K::Command,
        K::GestureEvent,
        K::StateHash,
        K::Measurement,
        K::Metric,
        K::ToolArming,
        K::SessionEnd,
    ] {
        assert!(kinds.contains(&k), "missing {k:?} in {kinds:?}");
    }
    // The session_start references the case.
    let first = parse_record(run.log.split(|b| *b == b'\n').next().unwrap()).unwrap();
    let LogBody::SessionStart(start) = first.body else {
        panic!("record 0")
    };
    assert_eq!(start.case, tc.case.case_ref());

    // Replay matches.
    let rep = replay(&run.log, tc.case.clone(), &config()).expect("replayable");
    assert!(rep.hashes_compared >= 5, "{rep:?}");
    assert!(rep.matches(), "{rep:?}");
    let _ = Engine::new(config(), identity()).expect("engine");
}

/// Measures `Engine::tick` on the reference scenario with the wall clock. It asserts nothing
/// about time (that depends on the machine); it prints the figures quoted in the README:
/// `cargo test -p starkpel-runtime --test suite -- --nocapture tick_compute`.
#[test]
fn tick_compute_time_on_the_reference_scenario() {
    use starkpel_runtime::{LogHistogram, TickSource};
    let tc = slab_case("timing");
    let mut engine = engine_with_case(&tc);
    let mut script = ScriptInput::new(
        &scenario_script(),
        120,
        1_000_000_000,
        &tc.case.case_ref(),
        &permit().authorized_users,
    )
    .expect("script compiles");
    let mut h = LogHistogram::new();
    let mut stepped = LogHistogram::new();
    for _ in 0..(9 * 120) {
        let now = 1_000_000_000 + engine.tick_count() * TICK_NS;
        let inputs = script.poll(engine.tick_count(), now);
        let start = std::time::Instant::now();
        let out = engine.tick(inputs);
        let ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        h.record(ns);
        if out.sim_stepped {
            stepped.record(ns);
        }
    }
    let us = |v: Option<u64>| v.unwrap_or(0) as f64 / 1000.0;
    eprintln!(
        "tick_compute: ticks={} tets={} p50={:.1}us p95={:.1}us p99={:.1}us max={:.1}us; \
         sim ticks={} p95={:.1}us",
        h.count(),
        engine.tissue_model().map_or(0, |t| t.tet_count()),
        us(h.percentile(50.0)),
        us(h.percentile(95.0)),
        us(h.percentile(99.0)),
        us(h.max()),
        stepped.count(),
        us(stepped.percentile(95.0)),
    );
    assert_eq!(h.count(), 9 * 120);
}

/// The input-script contract starts the simulated peripheral connected: a script whose first
/// `peripheral` step comes late (the contract example `pinch-and-retract.json` does this)
/// must still be able to change mode right after opening the session. An explicit step at
/// `t_ms` 0 wins over the initial state.
#[test]
fn script_without_an_initial_peripheral_step_starts_connected() {
    use starkpel_core::peripheral::PeripheralInputs;
    use starkpel_runtime::TickSource;
    let tc = slab_case("initial-peripheral");
    let script = |steps: serde_json::Value| -> InputScript {
        serde_json::from_value(json!({
            "script_format": 1, "name": "initial", "description": "initial peripheral",
            "hand_frame_rate_hz": 60, "duration_ms": 500, "steps": steps
        }))
        .expect("script")
    };
    let late = script(json!([
        {"t_ms": 0, "action": "open_session", "operator_index": 0},
        {"t_ms": 50, "action": "command", "command": {"name": "set_mode", "params": {"mode": "rehearsal"}}},
        {"t_ms": 400, "action": "peripheral", "clutch": false}
    ]));
    let mut input = ScriptInput::new(
        &late,
        120,
        1_000_000_000,
        &tc.case.case_ref(),
        &permit().authorized_users,
    )
    .expect("script compiles");
    let mut engine = engine_with_case(&tc);
    let mut results = Vec::new();
    for k in 0..60 {
        let now = 1_000_000_000 + engine.tick_count() * TICK_NS;
        let inputs = input.poll(engine.tick_count(), now);
        if k == 0 {
            assert_eq!(inputs.peripheral, Some(PeripheralInputs::INITIAL));
        }
        let out = engine.tick(inputs);
        results.extend(out.events.iter().filter_map(|e| match e {
            WsEvent::CommandResult(r) => Some((r.name, r.status, r.reason)),
            _ => None,
        }));
    }
    assert!(
        results.iter().all(|(_, s, _)| *s == CommandStatus::Applied),
        "{results:?}"
    );
    assert!(results.len() >= 4, "{results:?}");

    let explicit = script(json!([
        {"t_ms": 0, "action": "peripheral", "connected": true, "clutch": false, "stop": true}
    ]));
    let mut input = ScriptInput::new(
        &explicit,
        120,
        1_000_000_000,
        &tc.case.case_ref(),
        &permit().authorized_users,
    )
    .expect("script compiles");
    let first = input
        .poll(0, 1_000_000_000)
        .peripheral
        .expect("tick 0 levels");
    assert!(first.connected && first.stop_asserted, "{first:?}");
}
