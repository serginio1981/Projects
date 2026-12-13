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
    // The storage recovers: the recorder does not resume the session after the gap (that
    // would break the chain of every later line); the log stays a prefix that verifies.
    *sinks.fail_writes.lock().expect("lock") = false;
    let before = verify_log_bytes(&sinks.bytes(0).expect("log")).records;
    let reports = runner.run_ticks(5);
    assert!(reports.iter().any(|r| r.recorder_error.is_some()));
    let bytes = sinks.bytes(0).expect("log");
    let report = verify_log_bytes(&bytes);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert_eq!(report.records, before);
    let rep = replay(&bytes, tc.case.clone(), &config()).expect("replay of the prefix");
    assert!(rep.matches(), "{rep:?}");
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

// ---- replay: out-of-band close and structure rules (session-log §3 and §6.1) ---------------

fn log_lines(log: &[u8]) -> Vec<String> {
    log.split(|c| *c == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| String::from_utf8(l.to_vec()).unwrap())
        .collect()
}

/// Renumbers `seq` and recomputes every `prev`: an edited log whose chain verifies, so that
/// only the structure rules can reject it.
fn rechain(lines: &[String]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut out = Vec::new();
    let mut prev = "0".repeat(64);
    for (i, l) in lines.iter().enumerate() {
        let mut line = l.clone();
        let s = line.find("\"seq\":").unwrap() + 6;
        let e = s + line[s..].find(',').unwrap();
        line.replace_range(s..e, &i.to_string());
        let p = line.find("\"prev\":\"").unwrap() + 8;
        line.replace_range(p..p + 64, &prev);
        prev = hex::encode(Sha256::digest(line.as_bytes()));
        out.extend_from_slice(line.as_bytes());
        out.push(b'\n');
    }
    out
}

/// A session of the retraction scenario closed out of band (`shutdown`, no `end_session`
/// command), as the real-time loop does when the process stops.
fn shutdown_log(tc: &TestCase) -> Vec<u8> {
    let mut steps = retract_steps(true);
    steps.retain(|s| s["t_ms"].as_u64().unwrap_or(0) < 2500);
    let doc = serde_json::json!({"script_format": 1, "name": "rec", "description": "rec",
        "hand_frame_rate_hz": 60, "duration_ms": 3000, "steps": steps});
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
    let sinks = MemorySinkFactory::default();
    let recorder = SessionRecorder::new(Box::new(sinks.clone()), &config().recording);
    let mut runner = Runner::new(
        engine_with_case(tc),
        Box::new(input),
        Box::new(MemoryOutput::default()),
        Some(recorder),
        clock.clone(),
    );
    for _ in 0..305 {
        runner.step();
        clock.advance_nanos(TICK_NS);
    }
    runner.end_session(starkpel_core::common::SessionEndReason::Shutdown);
    runner.close().unwrap();
    sinks.bytes(0).unwrap()
}

/// The replay of a session closed by shutdown stops at the tick of `session_end`, closes the
/// session there and compares the final hash; a forged final hash is a divergence.
#[test]
fn replay_of_a_shutdown_session_checks_the_final_hash() {
    let tc = slab_case("replay-shutdown");
    let log = shutdown_log(&tc);
    let ls = log_lines(&log);
    let last = ls.last().unwrap();
    assert!(last.contains("\"kind\":\"session_end\"") && last.contains("\"shutdown\""));
    let rep = replay(&log, tc.case.clone(), &config()).expect("replay");
    assert!(rep.matches(), "{rep:?}");
    assert_eq!(rep.final_hash_matches, Some(true), "{rep:?}");
    assert_eq!(rep.config_matches, Some(true), "{rep:?}");
    let end_tick: u64 = {
        let v: serde_json::Value = serde_json::from_str(last).unwrap();
        v["data"]["tick"].as_u64().unwrap()
    };
    assert_eq!(rep.ticks.1, end_tick - 1, "no tick run past the close");

    let mut forged = ls.clone();
    let l = forged.last_mut().unwrap();
    let i = l.find("\"final_state_sha256\":\"").unwrap() + 22;
    l.replace_range(i..i + 64, &"a".repeat(64));
    let rep = replay(&rechain(&forged), tc.case.clone(), &config()).expect("replay");
    assert_eq!(rep.final_hash_matches, Some(false));
    assert!(!rep.matches());

    // Another configuration: informative, the replay still matches.
    let mut other = config();
    other.latency.report_window_ms += 1000;
    let rep = replay(&log, tc.case.clone(), &other).expect("replay");
    assert_eq!(rep.config_matches, Some(false));
    assert!(rep.matches(), "{rep:?}");
}

/// Logs whose chain verifies but that break a structure rule are not replayed.
#[test]
fn replay_refuses_logs_that_break_the_structure_rules() {
    let tc = slab_case("replay-structure");
    let ls = log_lines(&shutdown_log(&tc));
    assert!(replay(&rechain(&ls), tc.case.clone(), &config()).is_ok());
    // Rules the chain verifier of starkpel-core does not check itself: the edited chain must
    // verify, so only `replay` can refuse it. The others (session_end not last, record_count)
    // are refused by either.
    let refused_by = |lines: Vec<String>, what: &str, verifier_accepts: bool| {
        let bytes = rechain(&lines);
        let v = verify_log_bytes(&bytes);
        if verifier_accepts {
            assert!(
                v.is_replayable(),
                "{what}: the edited chain must verify: {v:?}"
            );
        }
        match replay(&bytes, tc.case.clone(), &config()) {
            Err(ReplayError::NotReplayable(m)) => eprintln!("{what}: {m}"),
            other => panic!("{what}: replayed: {other:?}"),
        }
    };
    let refused = |lines: Vec<String>, what: &str| refused_by(lines, what, true);
    let set_tick = |l: &mut String, tick: u64| {
        let s = l.find("\"tick\":").unwrap() + 7;
        let e = s + l[s..].find(|c: char| !c.is_ascii_digit()).unwrap();
        l.replace_range(s..e, &tick.to_string());
    };
    let hands = ls
        .iter()
        .rposition(|l| l.contains("\"kind\":\"input_hands\""))
        .unwrap();

    // A record whose tick is lower than the previous one (rule 7: the order of the records).
    let mut v = ls.clone();
    set_tick(&mut v[hands], 5);
    refused(v, "decreasing tick");

    // A second session_start.
    let mut v = ls.clone();
    v.insert(5, ls[0].clone());
    refused(v, "second session_start");

    // Record 1 is not input_peripheral.
    let mut v = ls.clone();
    let moved = v.remove(1);
    v.insert(2, moved);
    refused(v, "record 1 not input_peripheral");

    // session_end not last.
    let mut v = ls.clone();
    let end = v.pop().unwrap();
    v.insert(v.len() - 1, end);
    refused_by(v, "session_end not last", false);

    // record_count that is not seq + 1.
    let mut v = ls.clone();
    let l = v.last_mut().unwrap();
    let s = l.find("\"record_count\":").unwrap() + 15;
    let e = s + l[s..].find(|c: char| !c.is_ascii_digit()).unwrap();
    let n: u64 = l[s..e].parse().unwrap();
    l.replace_range(s..e, &(n + 1).to_string());
    refused_by(v, "record_count", false);

    // A completed end without the end_session command (rule 5).
    let mut v = ls.clone();
    let l = v.last_mut().unwrap();
    *l = l.replace("\"reason\":\"shutdown\"", "\"reason\":\"completed\"");
    refused(v, "completed without end_session");

    // An input record at the tick of an out-of-band close (it cannot have been applied).
    let mut v = ls.clone();
    let end_tick = {
        let j: serde_json::Value = serde_json::from_str(v.last().unwrap()).unwrap();
        j["data"]["tick"].as_u64().unwrap()
    };
    let mut moved = v.remove(hands);
    set_tick(&mut moved, end_tick);
    let t_ns = |l: &str| -> (usize, usize) {
        let s = l.find("\"t_ns\":").unwrap() + 7;
        (s, s + l[s..].find(|c: char| !c.is_ascii_digit()).unwrap())
    };
    let end_line = v.last().unwrap().clone();
    let (es, ee) = t_ns(&end_line);
    let (ms, me) = t_ns(&moved);
    moved.replace_range(ms..me, &end_line[es..ee]);
    let at = v.len() - 1;
    v.insert(at, moved);
    refused(v, "input at the close tick");
}
