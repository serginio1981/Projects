//! Determinism, replay, log integrity, recorder, histogram, hostile inputs.

use std::sync::Arc;

use crate::common::*;
use crate::end_to_end::run_scenario;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use starkpel_core::command::{ResetScope, RuntimeCommand as C, SnapshotAction, SnapshotSlot};
use starkpel_core::common::{
    CommandRejectReason as R, DestructiveTool, Mode, SupervisorReason as SR, SupervisorState as St,
    Tool,
};
use starkpel_core::session_log::{parse_record, verify_log_bytes, Verdict};
use starkpel_core::synth_hand::PoseKind;
use starkpel_core::time::{Clock, ManualClock, MonoNs};
use starkpel_core::ws::WsEvent;
use starkpel_core::Validate;
use starkpel_runtime::{
    replay, DirSinkFactory, LogHistogram, MemoryOutput, MemorySinkFactory, ReplayError, Runner,
    ScriptInput, SessionRecorder, TickInputs,
};

#[test]
fn two_runs_give_the_same_log_and_the_replay_matches() {
    let tc = slab_case("determinism");
    let a = run_scenario(&tc);
    let b = run_scenario(&tc);
    assert_eq!(a.log, b.log, "byte-identical logs");
    let hashes = |log: &[u8]| -> Vec<String> {
        log.split(|c| *c == b'\n')
            .filter(|l| !l.is_empty())
            .filter_map(|l| match parse_record(l).ok()?.body {
                starkpel_core::session_log::LogBody::StateHash(h) => Some(h.sha256.to_string()),
                _ => None,
            })
            .collect()
    };
    assert!(hashes(&a.log).len() >= 5);
    assert_eq!(hashes(&a.log), hashes(&b.log));
    let rep = replay(&a.log, tc.case.clone(), &config()).expect("replay");
    assert!(rep.matches(), "{rep:?}");
    assert_eq!(rep.final_hash_matches, Some(true));
}

#[test]
fn tampering_is_a_broken_chain_and_truncation_is_incomplete() {
    let tc = slab_case("tamper");
    let run = run_scenario(&tc);
    let lines: Vec<&[u8]> = run
        .log
        .split(|c| *c == b'\n')
        .filter(|l| !l.is_empty())
        .collect();
    // Alter one input record in the middle (a hand coordinate).
    let idx = lines
        .iter()
        .enumerate()
        .skip(lines.len() / 2)
        .find(|(_, l)| std::str::from_utf8(l).is_ok_and(|s| s.contains("\"kind\":\"input_hands\"")))
        .map(|(i, _)| i)
        .expect("an input_hands record");
    let mut tampered = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let mut line = l.to_vec();
        if i == idx {
            let pos = line
                .iter()
                .rposition(|c| c.is_ascii_digit() && *c != b'9')
                .expect("digit");
            line[pos] += 1;
        }
        tampered.extend_from_slice(&line);
        tampered.push(b'\n');
    }
    let report = verify_log_bytes(&tampered);
    assert_eq!(report.verdict, Verdict::Broken, "{report:?}");
    assert!(matches!(
        replay(&tampered, tc.case.clone(), &config()),
        Err(ReplayError::NotReplayable(_))
    ));

    // Truncated in the middle of the last line: intact and incomplete; replay still works.
    let cut = run.log.len() - 20;
    let report = verify_log_bytes(&run.log[..cut]);
    assert_eq!(report.verdict, Verdict::Incomplete);
    assert!(report.truncated_tail_bytes > 0);
    let rep = replay(&run.log[..cut], tc.case.clone(), &config()).expect("replay of truncated log");
    assert!(rep.divergences.is_empty(), "{rep:?}");
}

#[test]
fn file_recorder_survives_an_abrupt_stop_and_failures_raise_integrity() {
    let tc = slab_case("recorder");
    let dir = starkpel_scene::test_support::TempDir::new("runtime-logs");
    let mut steps = retract_steps(true);
    steps.retain(|s| s["t_ms"].as_u64().unwrap_or(0) < 2500);
    let doc = serde_json::json!({"script_format": 1, "name": "rec", "description": "rec", "hand_frame_rate_hz": 60, "duration_ms": 3000, "steps": steps});
    let script = serde_json::from_value(doc).expect("script");
    let input = ScriptInput::new(
        &script,
        120,
        1_000_000_000,
        &tc.case.case_ref(),
        &permit().authorized_users,
    )
    .expect("script");
    let clock = Arc::new(ManualClock::new(MonoNs(1_000_000_000)));
    let recorder = SessionRecorder::new(
        Box::new(DirSinkFactory::new(dir.path())),
        &config().recording,
    );
    let mut runner = Runner::new(
        engine_with_case(&tc),
        Box::new(input),
        Box::new(MemoryOutput::default()),
        Some(recorder),
        clock.clone(),
    );
    for _ in 0..300 {
        runner.step();
        clock.advance_nanos(TICK_NS);
    }
    let id = runner.engine().session_id().expect("session");
    drop(runner); // abrupt: no end_session, no close
    let bytes = std::fs::read(dir.path().join(format!("{id}.jsonl"))).expect("log file");
    let report = verify_log_bytes(&bytes);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(report.records > 50);
    let rep = replay(&bytes, tc.case.clone(), &config()).expect("replay");
    assert!(rep.matches(), "{rep:?}");

    // A sink that fails: the next tick raises integrity_incident (fault).
    let sinks = MemorySinkFactory::default();
    let input = ScriptInput::new(
        &script,
        120,
        1_000_000_000,
        &tc.case.case_ref(),
        &permit().authorized_users,
    )
    .expect("script");
    let recorder = SessionRecorder::new(Box::new(sinks.clone()), &config().recording);
    let clock = Arc::new(ManualClock::new(MonoNs(1_000_000_000)));
    let mut runner = Runner::new(
        engine_with_case(&tc),
        Box::new(input),
        Box::new(MemoryOutput::default()),
        Some(recorder),
        clock.clone(),
    );
    runner.run_ticks(20);
    *sinks.fail_writes.lock().expect("lock") = true;
    let reports = runner.run_ticks(5);
    assert!(reports.iter().any(|r| r.recorder_error.is_some()));
    assert_eq!(runner.engine().supervisor_state(), St::Fault);
    assert!(runner
        .engine()
        .supervisor_reasons()
        .contains(&SR::IntegrityIncident));
}

#[test]
fn histogram_percentiles_within_the_declared_error() {
    let mut rng = ChaCha8Rng::seed_from_u64(0x5eed);
    for n in [1usize, 7, 100, 10_000] {
        let mut h = LogHistogram::new();
        let mut values: Vec<u64> = (0..n)
            .map(|_| {
                let exp: f64 = rng.gen_range(0.0..37.0);
                2f64.powf(exp) as u64
            })
            .collect();
        for &v in &values {
            h.record(v);
        }
        values.sort_unstable();
        for p in [50.0, 90.0, 95.0, 99.0, 100.0] {
            let rank = ((p * n as f64) / 100.0).ceil().max(1.0) as usize;
            let exact = values[rank - 1];
            let got = h.percentile(p).expect("samples");
            let err = got.abs_diff(exact);
            assert!(err <= exact / 64, "n={n} p={p}: exact {exact} got {got}");
        }
        assert_eq!(h.min(), values.first().copied());
        assert_eq!(h.max(), values.last().copied());
    }
}

#[test]
fn hostile_inputs_do_not_panic() {
    let tc = slab_case("hostile");
    let mut e = engine_with_case(&tc);
    // Commands without a session, malformed values.
    let out = tick(
        &mut e,
        TickInputs {
            commands: vec![
                cmd(C::Undo {}),
                cmd(C::Playback {
                    playing: None,
                    phase: Some(f64::NAN),
                    speed: Some(f64::INFINITY),
                }),
                cmd(C::AcknowledgeRisk { risk_id: 999 }),
            ],
            ..TickInputs::default()
        },
    );
    let reasons = |out: &starkpel_runtime::TickOutputs| -> Vec<Option<R>> {
        out.events
            .iter()
            .filter_map(|e| match e {
                WsEvent::CommandResult(r) => Some(r.reason),
                _ => None,
            })
            .collect()
    };
    // Schema-invalid commands are rejected without evaluation; valid ones by group 1.
    assert_eq!(
        reasons(&out),
        vec![Some(R::NoSession), Some(R::OutOfRange), Some(R::NoSession)]
    );
    assert!(out.records.is_empty());
    open_session(&mut e, &tc);
    // NaN frame, stale frame, frame from the future, too many frames.
    let mut nan = frame_input(&e, 1, PoseKind::Open, HAND_RESECT);
    nan.frame.hands[0].joints[3][1] = f32::NAN;
    let mut stale = frame_input(&e, 2, PoseKind::Open, HAND_RESECT);
    stale.t_ingress_ns += 500_000_000;
    let mut future = frame_input(&e, 3, PoseKind::Open, HAND_RESECT);
    future.frame.t_capture_ns += 500_000_000;
    let out = tick(
        &mut e,
        TickInputs {
            hand_frames: vec![nan, stale, future],
            ..TickInputs::default()
        },
    );
    assert_eq!(out.rejected_frames, 3);
    assert!(out.records.iter().all(|r| !r.line.contains("input_hands")));
    let many: Vec<_> = (10..30)
        .map(|i| frame_input(&e, i, PoseKind::Open, HAND_RESECT))
        .collect();
    let out = tick(
        &mut e,
        TickInputs {
            hand_frames: many,
            ..TickInputs::default()
        },
    );
    assert_eq!(out.dropped_frames, 16);
    // Invalid commands in a session (peripheral connected, clutch released: active).
    let out = tick(
        &mut e,
        TickInputs {
            peripheral: Some(connected(false)),
            commands: vec![
                cmd(C::Playback {
                    playing: None,
                    phase: Some(f64::NAN),
                    speed: None,
                }),
                cmd(C::Playback {
                    playing: None,
                    phase: None,
                    speed: None,
                }),
                cmd(C::Undo {}),
                cmd(C::Snapshot {
                    action: SnapshotAction::Restore,
                    slot: SnapshotSlot::B,
                }),
                cmd(C::ArmTool {
                    tool: DestructiveTool::Resect,
                }),
                cmd(C::SetTool { tool: Tool::Resect }),
                cmd(C::StopRecording {}),
                cmd(C::StartSession {}),
            ],
            ..TickInputs::default()
        },
    );
    assert_eq!(
        e.supervisor_state(),
        St::Active,
        "invalid commands do not fault the engine"
    );
    // Records: only the six valid commands are logged.
    assert_eq!(
        out.records
            .iter()
            .filter(|r| r.line.contains("\"kind\":\"command\""))
            .count(),
        6
    );
    assert_eq!(
        reasons(&out),
        vec![
            Some(R::OutOfRange),
            Some(R::OutOfRange),
            Some(R::NothingToUndo),
            Some(R::UnknownSnapshot),
            Some(R::ToolNotDestructive),
            Some(R::InvalidInMode), // the session starts in function mode
            Some(R::NotRecording),
            Some(R::SessionActive),
        ]
    );
    // Time going back and random command storms: no panic, monotonic record times, valid
    // frames throughout.
    let mut rng = ChaCha8Rng::seed_from_u64(7);
    let mut last_t = 0u64;
    let ws = validator("ws-server-message");
    let mut outs = Vec::new();
    for k in 0..600u64 {
        let t = if k % 7 == 0 {
            5
        } else {
            1_000_000_000 + k * TICK_NS
        };
        let mut commands = Vec::new();
        for _ in 0..rng.gen_range(0..3) {
            commands.push(cmd(match rng.gen_range(0..10) {
                0 => C::SetMode {
                    mode: if rng.gen_bool(0.5) {
                        Mode::Rehearsal
                    } else {
                        Mode::Function
                    },
                },
                1 => C::SetTool {
                    tool: [
                        Tool::Navigate,
                        Tool::Clip,
                        Tool::Measure,
                        Tool::Retract,
                        Tool::Resect,
                        Tool::Incise,
                    ][rng.gen_range(0..6)],
                },
                2 => C::ArmTool {
                    tool: DestructiveTool::Resect,
                },
                3 => C::Undo {},
                4 => C::Reset {
                    scope: [ResetScope::View, ResetScope::Rehearsal, ResetScope::All]
                        [rng.gen_range(0..3)],
                },
                5 => C::Snapshot {
                    action: if rng.gen_bool(0.5) {
                        SnapshotAction::Save
                    } else {
                        SnapshotAction::Restore
                    },
                    slot: SnapshotSlot::A,
                },
                6 => C::Playback {
                    playing: Some(rng.gen_bool(0.5)),
                    phase: Some(rng.gen_range(-1.0..5.0)),
                    speed: Some(rng.gen_range(-1.0..3.0)),
                },
                7 => C::StartRecording { label: None },
                8 => C::DisarmTool {},
                _ => C::SetOperator {
                    user_id: user(if rng.gen_bool(0.5) {
                        "surgeon-a"
                    } else {
                        "surgeon-b"
                    }),
                },
            }));
        }
        let pose = [
            PoseKind::Open,
            PoseKind::Pinch,
            PoseKind::Fist,
            PoseKind::Flat,
            PoseKind::Point,
        ][rng.gen_range(0..5)];
        let jitter = glam::Vec3::new(
            rng.gen_range(-0.02..0.02),
            rng.gen_range(-0.02..0.02),
            rng.gen_range(-0.02..0.02),
        );
        let f = frame_input(&e, 100 + k, pose, HAND_RESECT + jitter);
        let out = e.tick(TickInputs {
            t_ns: t,
            peripheral: Some(connected(rng.gen_bool(0.7))),
            hand_frames: vec![f],
            commands,
            ..TickInputs::default()
        });
        for r in &out.records {
            let rec = parse_record(r.line.as_bytes()).expect("valid record");
            assert!(rec.t_ns >= last_t);
            last_t = rec.t_ns;
        }
        if let Some(f) = &out.frame {
            assert!(f.scene_state.validate().is_ok());
        }
        outs.push(out);
    }
    assert_ws_valid(&ws, &outs);
    assert!(e.session_id().is_some());
}

/// A clock that advances a little on every read, so that the phase marks of a tick differ.
struct TickingClock(std::sync::atomic::AtomicU64);

impl starkpel_core::time::Clock for TickingClock {
    fn now(&self) -> MonoNs {
        MonoNs(
            self.0
                .fetch_add(7_000, std::sync::atomic::Ordering::Relaxed),
        )
    }
}

#[test]
fn runner_probes_cover_every_stage() {
    use starkpel_core::common::LatencyStage;
    let tc = slab_case("probes");
    let script = crate::end_to_end::scenario_script();
    let input = ScriptInput::new(
        &script,
        120,
        1_000_000_000,
        &tc.case.case_ref(),
        &permit().authorized_users,
    )
    .expect("script");
    let clock = Arc::new(TickingClock(std::sync::atomic::AtomicU64::new(
        1_000_000_000,
    )));
    let mut runner = Runner::new(
        engine_with_case(&tc),
        Box::new(input),
        Box::new(MemoryOutput::default()),
        None,
        clock.clone(),
    );
    for _ in 0..700 {
        runner.step();
        clock
            .0
            .fetch_add(TICK_NS, std::sync::atomic::Ordering::Relaxed);
    }
    let now = clock.now().0;
    let report = runner.probes().report(now);
    assert!(report.validate().is_ok());
    let stages: Vec<_> = report.stages.iter().map(|s| s.stage).collect();
    for stage in LatencyStage::ALL {
        assert!(stages.contains(stage), "missing {stage:?} in {stages:?}");
    }
    assert!(report.frames_emitted > 300);
    assert!(report.runtime_target_met.is_some());
}
