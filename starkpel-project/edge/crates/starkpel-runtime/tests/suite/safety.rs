//! Supervisor behaviour in the engine, section 9 decisions and session rules.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::common::*;
use glam::Vec3;
use serde_json::json;
use starkpel_core::command::{CommandName as N, ResetScope, RuntimeCommand as C};
use starkpel_core::common::{
    CommandRejectReason as R, CommandStatus as S, Plan, PlanStage, Quality, RiskKind,
    SupervisorReason as SR, SupervisorState as St,
};
use starkpel_core::session_log::{parse_record, LogBody, Metric, SimConfigCause};
use starkpel_core::ws::WsEvent;
use starkpel_runtime::{
    replay_with_factory, BoxedTissue, Engine, EngineMode, LatencyObservation, TickInputs,
    TissueFactory, XpbdFactory,
};
use starkpel_scene::SimRegionData;
use starkpel_sim::{
    BladeSweep, GrabId, NearestNode, Quality as SimQuality, RayInterval, Region, RemovalReport,
    SimError, Snapshot, StepStats, SurfaceProximity, TissueModel,
};

fn kinds(log: &[u8]) -> Vec<LogBody> {
    log.split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| parse_record(l).expect("record").body)
        .collect()
}

// ---- section 9 -----------------------------------------------------------------------------

#[test]
fn unarmed_destructive_tool_removes_nothing() {
    let tc = slab_case("unarmed");
    let mut d = Driver::new(&tc, engine_with_case(&tc), resect_steps(false), 4000);
    d.run_until_ms(3600);
    let s = d.last_frame();
    assert!(!s.tool_armed);
    assert_eq!(s.sim.removed_volume_mm3, 0.0);
    assert_eq!(s.sim.removed_tet_count, 0);
}

#[test]
fn armed_stroke_removes_and_stop_mid_stroke_removes_nothing_more() {
    let tc = slab_case("stop-mid");
    // Reference: the armed stroke removes tissue.
    let mut d = Driver::new(&tc, engine_with_case(&tc), resect_steps(true), 4000);
    d.run_until_ms(3600);
    assert!(d.last_frame().sim.removed_volume_mm3 > 0.0);
    // Same stroke with the stop asserted in the middle: nothing is removed, the simulation
    // and the playback freeze, the tool is disarmed.
    let mut steps = resect_steps(true);
    steps.push(periph(1800, json!({"stop": true})));
    let mut d = Driver::new(&tc, engine_with_case(&tc), steps, 4000);
    d.run_until_ms(1900);
    let before = d.engine.tissue_model().expect("tissue").step_index();
    d.run_until_ms(3600);
    let s = d.last_frame();
    assert_eq!(s.supervisor.state, St::Stopped);
    assert!(s.supervisor.reasons.contains(&SR::StopAsserted));
    assert!(!s.tool_armed);
    assert_eq!(s.sim.removed_volume_mm3, 0.0);
    assert_eq!(
        d.engine.tissue_model().expect("tissue").step_index(),
        before,
        "frozen"
    );
    assert!(d
        .events()
        .any(|e| matches!(e, WsEvent::ToolArming(a) if !a.armed)));
}

fn perforating_engine(tc: &TestCase) -> Engine {
    let mut cfg = config();
    cfg.gesture.interaction.resect_radius_m = 0.006;
    let mut e = Engine::new(cfg, identity()).expect("engine");
    e.load_case(tc.case.clone()).expect("case");
    e.set_permit(Some(permit()));
    e
}

#[test]
fn through_wall_resection_raises_a_risk_and_blocks_until_acknowledged() {
    let tc = slab_case("perforation");
    let mut steps = resect_steps(true);
    // A second armed stroke 15 mm further, while the risk is pending.
    let r2 = HAND_RESECT + Vec3::new(0.0, 0.015, 0.0);
    let s2 = r2 + Vec3::new(0.012, 0.0, 0.0);
    steps.push(pose(3500, "point", r2, "smoothstep"));
    steps.push(command_step(3600, "arm_tool", json!({"tool": "resect"})));
    steps.push(periph(3700, json!({"clutch": true})));
    steps.push(pose(4300, "pinch", r2, "linear"));
    steps.push(pose(5500, "pinch", s2, "smoothstep"));
    steps.push(pose(6100, "point", s2, "linear"));
    steps.push(periph(6400, json!({"clutch": false})));
    let mut d = Driver::new(&tc, perforating_engine(&tc), steps, 7000);
    d.run_until_ms(3400);
    let s = d.last_frame().clone();
    let first_volume = s.sim.removed_volume_mm3;
    assert!(first_volume > 0.0);
    assert_eq!(s.pending_risks.len(), 1, "{:?}", s.pending_risks);
    let risk = s.pending_risks[0].clone();
    assert_eq!(risk.kind, RiskKind::Perforation);
    assert_eq!(risk.risk_id, 1);
    assert!(d.engine.residual_thickness_mm().is_some_and(|t| t < 1e-3));
    // Second stroke while pending: nothing more is removed.
    d.run_until_ms(6800);
    assert_eq!(d.last_frame().sim.removed_volume_mm3, first_volume);
    // Acknowledge: removed from pending, logged with the operator.
    d.step_with(|i| i.commands.push(cmd(C::AcknowledgeRisk { risk_id: 1 })));
    d.step_with(|i| i.commands.push(cmd(C::AcknowledgeRisk { risk_id: 1 })));
    let results = d.results();
    let acks: Vec<_> = results
        .iter()
        .filter(|r| r.0 == N::AcknowledgeRisk)
        .collect();
    assert_eq!(acks[0].1, S::Applied);
    assert_eq!(acks[1].2, Some(R::UnknownRisk));
    d.run(2);
    assert!(d.last_frame().pending_risks.is_empty());
    let log = kinds(&d.log());
    assert!(log
        .iter()
        .any(|b| matches!(b, LogBody::RiskEvent(r) if r.risk.kind == RiskKind::Perforation)));
    assert!(log.iter().any(|b| matches!(b, LogBody::RiskAck(a) if a.risk_id == 1 && a.acknowledged_by == user("surgeon-a"))));
}

#[test]
fn operator_rules_and_plan_records() {
    let tc = slab_case("operator");
    let mut e = engine_with_case(&tc);
    open_session(&mut e, &tc);
    let mut outs = Vec::new();
    outs.push(tick(
        &mut e,
        TickInputs {
            peripheral: Some(connected(true)),
            commands: vec![
                cmd(C::SetOperator {
                    user_id: user("intruder"),
                }),
                cmd(C::SetOperator {
                    user_id: user("surgeon-b"),
                }),
                cmd(C::SubmitPlan {
                    stage: PlanStage::Baseline,
                    plan: Plan::SKIPPED,
                }),
                cmd(C::SubmitPlan {
                    stage: PlanStage::Baseline,
                    plan: Plan::SKIPPED,
                }),
            ],
            ..TickInputs::default()
        },
    ));
    let results: Vec<_> = outs[0]
        .events
        .iter()
        .filter_map(|e| match e {
            WsEvent::CommandResult(r) => Some((r.status, r.reason)),
            _ => None,
        })
        .collect();
    assert_eq!(results[0], (S::Rejected, Some(R::UnauthorizedUser)));
    assert_eq!(results[1], (S::Applied, None));
    assert_eq!(results[2], (S::Applied, None));
    assert_eq!(results[3], (S::Rejected, Some(R::AlreadySubmitted)));
    // Handover pauses (latched) until the clutch is released.
    assert_eq!(e.supervisor_state(), St::Paused);
    assert!(e.supervisor_reasons().contains(&SR::OperatorHandover));
    outs.push(tick(
        &mut e,
        TickInputs {
            peripheral: Some(connected(false)),
            ..TickInputs::default()
        },
    ));
    assert_eq!(e.supervisor_state(), St::Active);
    let log = kinds(&log_bytes(&outs));
    assert!(log
        .iter()
        .any(|b| matches!(b, LogBody::OperatorChange(c) if c.to == user("surgeon-b"))));
    assert!(log
        .iter()
        .any(|b| matches!(b, LogBody::Metric(Metric::Plan(p)) if p.operator == user("surgeon-b"))));
    let rejected_logged = log
        .iter()
        .any(|b| matches!(b, LogBody::Command(c) if c.reason == Some(R::UnauthorizedUser)));
    assert!(rejected_logged, "rejected commands are logged too");
}

#[test]
fn session_needs_permit_identity_and_operator() {
    let tc = slab_case("session");
    let mut e = Engine::new(config(), identity()).expect("engine");
    let start = |e: &mut Engine, cmds: Vec<C>| {
        let out = tick(
            e,
            TickInputs {
                commands: cmds.into_iter().map(cmd).collect(),
                ..TickInputs::default()
            },
        );
        out.events
            .iter()
            .filter_map(|ev| match ev {
                WsEvent::CommandResult(r) => Some(r.reason),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        start(&mut e, vec![C::StartSession {}]),
        vec![Some(R::NoCaseLoaded)]
    );
    e.load_case(tc.case.clone()).expect("case");
    assert_eq!(
        start(&mut e, vec![C::StartSession {}]),
        vec![Some(R::NotAuthorized)]
    );
    assert_eq!(
        start(&mut e, vec![C::ConfirmCaseIdentity(tc.case.case_ref())]),
        vec![Some(R::NotAuthorized)]
    );
    e.set_permit(Some(permit()));
    assert_eq!(
        start(&mut e, vec![C::StartSession {}]),
        vec![Some(R::IdentityNotConfirmed)]
    );
    let mut wrong = tc.case.case_ref();
    wrong.case_version += 1;
    assert_eq!(
        start(&mut e, vec![C::ConfirmCaseIdentity(wrong)]),
        vec![Some(R::CaseMismatch)]
    );
    assert_eq!(
        start(
            &mut e,
            vec![
                C::ConfirmCaseIdentity(tc.case.case_ref()),
                C::StartSession {}
            ]
        ),
        vec![None, Some(R::NoOperator)]
    );
    assert_eq!(
        start(
            &mut e,
            vec![
                C::SetOperator {
                    user_id: user("surgeon-a")
                },
                C::StartSession {}
            ]
        ),
        vec![None, None]
    );
    assert!(e.session_id().is_some());
    let identity = e.case_identity().expect("identity");
    assert_eq!(identity.title, "Test phantom");
    assert_eq!(identity.case, tc.case.case_ref());
    assert!(identity.scope_note.is_some());
    // Permit revoked during the session: it goes on, the reason is listed when not active.
    e.set_permit(None);
    tick(
        &mut e,
        TickInputs {
            peripheral: Some(starkpel_core::peripheral::PeripheralInputs::DISCONNECTED),
            ..TickInputs::default()
        },
    );
    assert!(e.session_id().is_some());
    assert!(e.supervisor_reasons().contains(&SR::NoSessionPermit));
}

// ---- supervisor ------------------------------------------------------------------------------

#[test]
fn tracking_loss_mid_grab_releases_it() {
    let tc = slab_case("track-loss");
    let mut steps = retract_steps(true);
    steps.retain(|s| s["t_ms"].as_u64().unwrap_or(0) < 2000);
    steps.push(json!({"t_ms": 1900, "action": "hand_remove", "hand": "right"}));
    let mut d = Driver::new(&tc, engine_with_case(&tc), steps, 3000);
    d.run_until_ms(1800);
    assert!(
        d.last_frame().sim.grab_count > 0,
        "grabbing before the loss"
    );
    d.run_until_ms(2900);
    let s = d.last_frame();
    assert_eq!(s.sim.grab_count, 0);
    assert_eq!(s.supervisor.state, St::Paused);
    assert!(s.supervisor.reasons.contains(&SR::TrackingLost));
    assert!(d
        .transitions()
        .iter()
        .any(|(to, r)| *to == St::Paused && r.contains(&SR::TrackingLost)));
}

#[test]
fn peripheral_lost_gives_the_safe_state() {
    let tc = slab_case("periph-lost");
    let mut steps = retract_steps(true);
    steps.push(periph(1800, json!({"connected": false})));
    let mut d = Driver::new(&tc, engine_with_case(&tc), steps, 3000);
    d.run_until_ms(1700);
    assert!(d.last_frame().sim.grab_count > 0);
    d.run_until_ms(2000);
    let s = d.last_frame();
    assert_eq!(s.supervisor.state, St::Stopped);
    assert!(s.supervisor.reasons.contains(&SR::PeripheralLost));
    assert!(!s.supervisor.interaction_enabled);
    assert_eq!(s.sim.grab_count, 0);
    assert!(!s.peripheral.clutch_pressed && s.peripheral.stop_asserted);
    // Commands blocked in stopped (S/F column), arm_tool first of all.
    d.step_with(|i| {
        i.commands.push(cmd(C::SetTool {
            tool: starkpel_core::common::Tool::Resect,
        }));
        i.commands.push(cmd(C::ArmTool {
            tool: starkpel_core::common::DestructiveTool::Incise,
        }));
        i.commands.push(cmd(C::DisarmTool {}));
    });
    let r = d.results();
    let n = r.len();
    assert_eq!(r[n - 3].2, Some(R::SupervisorBlocked));
    assert_eq!(r[n - 2].2, Some(R::SupervisorBlocked));
    assert_eq!(r[n - 1].1, S::Applied);
}

#[test]
fn without_clutch_the_scene_does_not_change() {
    let tc = slab_case("no-clutch");
    let mut d = Driver::new(&tc, engine_with_case(&tc), retract_steps(false), 3200);
    d.run_until_ms(3100);
    let s = d.last_frame();
    assert!(!d.outputs.iter().filter_map(|o| o.frame.as_ref()).any(|f| f
        .scene_state
        .sim
        .grab_count
        > 0));
    assert!(!s.supervisor.interaction_enabled);
    assert_eq!(s.model_transform, tc.case.default_model_transform());
    assert_eq!(s.sim.removed_tet_count, 0);
}

/// A tissue that diverges once at a given step.
struct Flaky {
    inner: BoxedTissue,
    fail_at: Arc<AtomicU64>,
}

impl TissueModel for Flaky {
    fn node_count(&self) -> usize {
        self.inner.node_count()
    }
    fn tet_count(&self) -> usize {
        self.inner.tet_count()
    }
    fn live_tet_count(&self) -> usize {
        self.inner.live_tet_count()
    }
    fn positions(&self) -> &[Vec3] {
        self.inner.positions()
    }
    fn step_index(&self) -> u64 {
        self.inner.step_index()
    }
    fn set_quality(&mut self, q: SimQuality) {
        self.inner.set_quality(q);
    }
    fn step(&mut self) -> Result<StepStats, SimError> {
        let at = self.fail_at.load(Ordering::SeqCst);
        if at != 0 && self.inner.step_index() + 1 == at {
            self.fail_at.store(0, Ordering::SeqCst);
            return Err(SimError::Diverged { step: at });
        }
        self.inner.step()
    }
    fn grab_begin(&mut self, c: Vec3, r: f32) -> Option<GrabId> {
        self.inner.grab_begin(c, r)
    }
    fn grab_move(&mut self, id: GrabId, t: Vec3) -> Result<(), SimError> {
        self.inner.grab_move(id, t)
    }
    fn grab_end(&mut self, id: GrabId) -> bool {
        self.inner.grab_end(id)
    }
    fn release_all_grabs(&mut self) -> usize {
        self.inner.release_all_grabs()
    }
    fn grab_count(&self) -> usize {
        self.inner.grab_count()
    }
    fn resect(&mut self, region: &Region) -> RemovalReport {
        self.inner.resect(region)
    }
    fn incise(&mut self, sweep: &BladeSweep) -> RemovalReport {
        self.inner.incise(sweep)
    }
    fn surface_triangles(&self) -> &[[u32; 3]] {
        self.inner.surface_triangles()
    }
    fn surface_version(&self) -> u32 {
        self.inner.surface_version()
    }
    fn snapshot(&self) -> Snapshot {
        self.inner.snapshot()
    }
    fn restore(&mut self, s: &Snapshot) -> Result<(), SimError> {
        self.inner.restore(s)
    }
    fn removed_volume(&self) -> f64 {
        self.inner.removed_volume()
    }
    fn ray_thickness(&self, o: Vec3, d: Vec3) -> Vec<RayInterval> {
        self.inner.ray_thickness(o, d)
    }
    fn nearest_node(&self, p: Vec3) -> Option<NearestNode> {
        self.inner.nearest_node(p)
    }
    fn distance_to_surface(&self, p: Vec3) -> Option<SurfaceProximity> {
        self.inner.distance_to_surface(p)
    }
    fn state_hash(&self) -> [u8; 32] {
        self.inner.state_hash()
    }
}

struct FlakyFactory(Arc<AtomicU64>);

impl TissueFactory for FlakyFactory {
    fn build(
        &self,
        region: &SimRegionData,
        material: &starkpel_core::manifest::Material,
        settings: &starkpel_runtime::config::SimSettingsConfig,
        tick_rate_hz: u32,
        quality: Quality,
    ) -> Result<BoxedTissue, String> {
        let inner = XpbdFactory.build(region, material, settings, tick_rate_hz, quality)?;
        Ok(Box::new(Flaky {
            inner,
            fail_at: self.0.clone(),
        }))
    }
}

#[test]
fn divergence_gives_fault_and_reset_restores() {
    let tc = slab_case("diverge");
    let fail_at = Arc::new(AtomicU64::new(0));
    let mut e = Engine::with_factory(
        config(),
        identity(),
        Box::new(FlakyFactory(fail_at.clone())),
        EngineMode::Live,
    )
    .expect("engine");
    e.load_case(tc.case.clone()).expect("case");
    e.set_permit(Some(permit()));
    let mut d = Driver::new(&tc, e, retract_steps(true), 3000);
    d.run_until_ms(1800);
    assert!(d.last_frame().sim.grab_count > 0);
    let at = d.engine.tissue_model().expect("tissue").step_index() + 3;
    fail_at.store(at, Ordering::SeqCst);
    d.run(6);
    let s = d.last_frame();
    assert_eq!(s.supervisor.state, St::Fault);
    assert!(s.supervisor.reasons.contains(&SR::SimUnstable));
    assert_eq!(s.sim.grab_count, 0);
    let frozen = d.engine.tissue_model().expect("tissue").step_index();
    d.run(4);
    assert_eq!(
        d.engine.tissue_model().expect("tissue").step_index(),
        frozen
    );
    // set_tool is blocked in fault; reset rehearsal is accepted and restores.
    d.step_with(|i| {
        i.commands.push(cmd(C::SetTool {
            tool: starkpel_core::common::Tool::Navigate,
        }));
        i.commands.push(cmd(C::Reset {
            scope: ResetScope::Rehearsal,
        }));
        i.peripheral = Some(connected(false));
    });
    let r = d.results();
    assert_eq!(r[r.len() - 2].2, Some(R::SupervisorBlocked));
    assert_eq!(r[r.len() - 1].1, S::Applied);
    d.run(2);
    assert_eq!(d.engine.supervisor_state(), St::Active);
    let initial = {
        let mut probe = Engine::new(config(), identity()).expect("engine");
        probe.load_case(tc.case.clone()).expect("case");
        probe.state_hash()
    };
    assert_eq!(
        d.engine.state_hash(),
        initial,
        "back to the initial state (no steps since reset with zero velocity)"
    );
}

#[test]
fn sustained_latency_degrades_then_recovers_and_replays() {
    let tc = slab_case("latency");
    let mut cfg = config();
    cfg.degrade.recovery_hold_ms = 500;
    cfg.degrade.min_change_interval_ms = 200;
    cfg.sim.quality = Quality::High;
    let mut e = Engine::new(cfg.clone(), identity()).expect("engine");
    e.load_case(tc.case.clone()).expect("case");
    e.set_permit(Some(permit()));
    let mut d = Driver::new(&tc, e, prefix("navigate"), 4000);
    d.run_until_ms(200);
    let bad = LatencyObservation {
        runtime_p95_us: Some(25_000),
        tick_compute_p95_us: Some(2_000),
        tick_compute_over_limit: 0,
        window_ticks: 240,
    };
    let good = LatencyObservation {
        runtime_p95_us: Some(3_000),
        tick_compute_p95_us: Some(1_000),
        tick_compute_over_limit: 0,
        window_ticks: 240,
    };
    for _ in 0..20 {
        d.step_with(|i| i.latency = Some(bad));
    }
    let s = d.last_frame();
    assert_eq!(s.supervisor.state, St::Degraded);
    assert_eq!(s.supervisor.quality, Quality::Medium);
    assert_eq!(s.supervisor.configured_quality, Quality::High);
    for _ in 0..200 {
        d.step_with(|i| i.latency = Some(good));
    }
    assert_eq!(d.engine.supervisor_state(), St::Active);
    assert_eq!(d.engine.quality(), (Quality::High, Quality::High));
    // A shadow change mid-session is recorded too.
    d.step_with(|i| {
        i.sim_config.push(starkpel_runtime::SimConfigChange {
            quality: Quality::Low,
            cause: SimConfigCause::Shadow,
        })
    });
    d.run(130);
    d.step_with(|i| i.commands.push(cmd(C::EndSession {})));
    let log = d.log();
    let causes: Vec<_> = kinds(&log)
        .into_iter()
        .filter_map(|b| match b {
            LogBody::SimConfig(s) => Some(s.cause),
            _ => None,
        })
        .collect();
    assert_eq!(
        causes,
        vec![
            SimConfigCause::LatencyDegrade,
            SimConfigCause::LatencyRestore,
            SimConfigCause::Shadow
        ]
    );
    let rep =
        replay_with_factory(&log, tc.case.clone(), &cfg, Box::new(XpbdFactory)).expect("replay");
    assert!(rep.matches(), "{rep:?}");
    assert!(rep.hashes_compared > 0);
}

/// ws-protocol §7.4, example of the evaluation groups: `start_session` with the supervisor in
/// `fault` and the identity not confirmed is rejected with `supervisor_blocked` (group 2)
/// before `identity_not_confirmed` (group 3); commands marked «sí» for F are still evaluated.
#[test]
fn start_session_in_fault_is_supervisor_blocked() {
    let tc = slab_case("fault-start");
    let mut e = engine_with_case(&tc);
    tick(
        &mut e,
        TickInputs {
            integrity_incident: true,
            ..TickInputs::default()
        },
    );
    assert_eq!(e.supervisor_state(), St::Fault);
    let out = tick(
        &mut e,
        TickInputs {
            commands: vec![
                cmd(C::StartSession {}),
                cmd(C::ConfirmCaseIdentity(tc.case.case_ref())),
                cmd(C::SetOperator {
                    user_id: user("surgeon-a"),
                }),
                cmd(C::StartSession {}),
            ],
            ..TickInputs::default()
        },
    );
    let results: Vec<_> = out
        .events
        .iter()
        .filter_map(|ev| match ev {
            WsEvent::CommandResult(r) => Some((r.name, r.status, r.reason)),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        vec![
            (N::StartSession, S::Rejected, Some(R::SupervisorBlocked)),
            (N::ConfirmCaseIdentity, S::Applied, None),
            (N::SetOperator, S::Applied, None),
            (N::StartSession, S::Rejected, Some(R::SupervisorBlocked)),
        ]
    );
    assert!(e.session_id().is_none());
}

/// A shadow change that only moves the configured quality (to the one the governor already
/// degraded to) is a `sim_config` record: it clears `latency_budget_exceeded`, and the replay
/// rebuilds the supervisor from the log.
#[test]
fn a_change_of_the_configured_quality_alone_is_recorded() {
    let tc = slab_case("configured-quality");
    let mut cfg = config();
    cfg.sim.quality = Quality::High;
    let mut e = Engine::new(cfg.clone(), identity()).expect("engine");
    e.load_case(tc.case.clone()).expect("case");
    e.set_permit(Some(permit()));
    let mut d = Driver::new(&tc, e, prefix("navigate"), 4000);
    d.run_until_ms(200);
    assert!(d.engine.session_id().is_some());
    let bad = LatencyObservation {
        runtime_p95_us: Some(25_000),
        tick_compute_p95_us: Some(2_000),
        tick_compute_over_limit: 0,
        window_ticks: 240,
    };
    d.step_with(|i| i.latency = Some(bad));
    assert_eq!(d.engine.quality(), (Quality::Medium, Quality::High));
    assert_eq!(d.engine.supervisor_state(), St::Degraded);
    d.step_with(|i| {
        i.sim_config.push(starkpel_runtime::SimConfigChange {
            quality: Quality::Medium,
            cause: SimConfigCause::Shadow,
        });
    });
    assert_eq!(d.engine.quality(), (Quality::Medium, Quality::Medium));
    assert_eq!(d.engine.supervisor_state(), St::Active);
    d.run(30);
    d.step_with(|i| i.commands.push(cmd(C::EndSession {})));
    let log = d.log();
    let changes: Vec<_> = kinds(&log)
        .into_iter()
        .filter_map(|b| match b {
            LogBody::SimConfig(s) => Some((s.cause, s.quality)),
            _ => None,
        })
        .collect();
    assert_eq!(
        changes,
        vec![
            (SimConfigCause::LatencyDegrade, Quality::Medium),
            (SimConfigCause::Shadow, Quality::Medium)
        ]
    );
    let rep =
        replay_with_factory(&log, tc.case.clone(), &cfg, Box::new(XpbdFactory)).expect("replay");
    assert!(rep.matches(), "{rep:?}");
}
