//! Helpers shared by the integration tests: synthetic hands, a tick-driven session and the
//! contract validator of `gesture_event`.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use glam::{Quat, Vec3};
use rand::Rng;
use rand_chacha::ChaCha8Rng;
use serde_json::Value;
use starkpel_core::common::Tool;
use starkpel_core::gesture_event::{GestureEvent, GesturePhase};
use starkpel_core::hand::{Hand, HandFrame, Handedness};
use starkpel_core::ids::Slug;
use starkpel_core::peripheral::PeripheralInputs;
use starkpel_core::synth_hand::{PoseKind, PosePlacement, SynthHand};
use starkpel_core::Validate;
use starkpel_gesture::{
    Action, GestureConfig, InteractionEngine, ProximityQuery, RuntimeGate, StepInput, StepOutput,
    TimedFrame,
};

/// 120 Hz.
pub const TICK_NS: u64 = 8_333_333;

/// Contract schemas directory.
pub const SCHEMA_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../contracts/jsonschema");

/// Default palm position of the right hand (left hand mirrored), metres.
pub const RIGHT_PALM: Vec3 = Vec3::new(0.12, 0.25, -0.30);
pub const LEFT_PALM: Vec3 = Vec3::new(-0.12, 0.25, -0.30);

pub fn palm_of(hand: Handedness) -> Vec3 {
    match hand {
        Handedness::Left => LEFT_PALM,
        Handedness::Right => RIGHT_PALM,
    }
}

/// Canonical pose placed at `position` with `orientation`.
pub fn pose(kind: PoseKind, hand: Handedness, position: Vec3, orientation: Quat) -> Hand {
    SynthHand::embedded().pose(kind, hand, position, orientation)
}

/// Blend of two poses at the same placement (`w` = 0 is `a`).
pub fn blend(a: PoseKind, b: PoseKind, w: f32, hand: Handedness, position: Vec3) -> Hand {
    let pa = PosePlacement {
        kind: a,
        position,
        orientation: Quat::IDENTITY,
    };
    let pb = PosePlacement { kind: b, ..pa };
    let joints = SynthHand::embedded().interpolate(hand, &pa, &pb, w);
    Hand::from_vec3(hand, 1.0, &joints)
}

/// Standard normal sample (Box-Muller).
pub fn gaussian(rng: &mut ChaCha8Rng) -> f32 {
    let u1: f64 = rng.gen_range(1e-12..1.0);
    let u2: f64 = rng.gen_range(0.0..1.0);
    ((-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()) as f32
}

/// Adds isotropic Gaussian noise of standard deviation `sigma_m` to every joint.
pub fn noisy(hand: &Hand, rng: &mut ChaCha8Rng, sigma_m: f32) -> Hand {
    let mut joints = hand.joints_vec3();
    for j in &mut joints {
        *j += Vec3::new(gaussian(rng), gaussian(rng), gaussian(rng)) * sigma_m;
    }
    Hand::from_vec3(hand.handedness, hand.confidence, &joints)
}

/// Clutch pressed, connected, no stop, aux released.
pub const CLUTCH: PeripheralInputs = PeripheralInputs {
    connected: true,
    clutch_pressed: true,
    stop_asserted: false,
    aux_pressed: false,
};

/// Connected, everything released.
pub const IDLE: PeripheralInputs = PeripheralInputs::INITIAL;

/// A session driven tick by tick: one frame per tick with the given hands.
pub struct Session {
    pub engine: InteractionEngine,
    pub tick: u64,
    pub frame_id: u64,
    pub peripheral: PeripheralInputs,
    pub gate: RuntimeGate,
    pub log: Vec<StepOutput>,
}

impl Session {
    pub fn new(config: GestureConfig) -> Self {
        Self {
            engine: InteractionEngine::new(config).expect("valid configuration"),
            tick: 0,
            frame_id: 0,
            peripheral: IDLE,
            gate: RuntimeGate::OPEN,
            log: Vec::new(),
        }
    }

    pub fn with_defaults() -> Self {
        Self::new(GestureConfig::default())
    }

    /// One tick with one frame holding `hands` (no frame when `hands` is `None`).
    pub fn step_with(
        &mut self,
        hands: Option<Vec<Hand>>,
        proximity: Option<&dyn ProximityQuery>,
    ) -> StepOutput {
        self.tick += 1;
        let frame = hands.map(|hands| {
            self.frame_id += 1;
            HandFrame {
                frame_id: self.frame_id,
                t_capture_ns: self.tick * TICK_NS,
                source: Slug::new("synthetic").expect("valid slug"),
                hands,
            }
        });
        let timed: Vec<TimedFrame<'_>> = frame
            .iter()
            .map(|f| TimedFrame {
                frame: f,
                t_ingress_ns: f.t_capture_ns + 2_000_000,
            })
            .collect();
        let input = StepInput {
            tick: self.tick,
            frames: &timed,
            peripheral: self.peripheral,
            gate: self.gate,
            proximity,
        };
        let out = self.engine.step(&input);
        self.log.push(out.clone());
        out
    }

    pub fn step(&mut self, hands: Vec<Hand>) -> StepOutput {
        self.step_with(Some(hands), None)
    }

    /// Several ticks with the same hands; returns the outputs concatenated.
    pub fn hold(&mut self, hands: &[Hand], ticks: u32) -> StepOutput {
        let mut all = StepOutput::default();
        for _ in 0..ticks {
            let out = self.step(hands.to_vec());
            merge(&mut all, out);
        }
        all
    }

    /// Several ticks without frames.
    pub fn absent(&mut self, ticks: u32) -> StepOutput {
        let mut all = StepOutput::default();
        for _ in 0..ticks {
            let out = self.step_with(None, None);
            merge(&mut all, out);
        }
        all
    }

    /// Applies a command output to the log and returns it.
    pub fn command(&mut self, out: StepOutput) -> StepOutput {
        self.log.push(out.clone());
        out
    }

    /// Every gesture event so far.
    pub fn events(&self) -> Vec<GestureEvent> {
        self.log
            .iter()
            .flat_map(|o| o.gesture_events.iter().copied())
            .collect()
    }

    /// Every action so far.
    pub fn actions(&self) -> Vec<Action> {
        self.log
            .iter()
            .flat_map(|o| o.actions.iter().copied())
            .collect()
    }

    pub fn set_tool(&mut self, tool: Tool) -> StepOutput {
        let out = self.engine.set_tool(tool);
        self.command(out)
    }
}

pub fn merge(all: &mut StepOutput, out: StepOutput) {
    all.gesture_events.extend(out.gesture_events);
    all.actions.extend(out.actions);
    all.targeting.extend(out.targeting);
}

/// Validator of `gesture-event.schema.json` with every contract schema registered under its
/// `$id`.
pub fn gesture_event_validator() -> jsonschema::Validator {
    let mut schemas: BTreeMap<String, Value> = BTreeMap::new();
    for entry in std::fs::read_dir(Path::new(SCHEMA_DIR)).expect("schema directory") {
        let path = entry.expect("entry").path();
        let Some(name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".schema.json"))
        else {
            continue;
        };
        let text = std::fs::read_to_string(&path).expect("schema file");
        let value: Value = serde_json::from_str(&text).expect("schema JSON");
        schemas.insert(name.to_owned(), value);
    }
    let mut options = jsonschema::options();
    for (name, schema) in &schemas {
        let resource = jsonschema::Resource::from_contents(schema.clone()).expect("resource");
        options.with_resource(format!("urn:starkpel:contracts:v1:{name}"), resource);
    }
    options
        .build(&schemas["gesture-event"])
        .expect("gesture-event schema compiles")
}

/// Every event satisfies `Validate` and the JSON schema.
pub fn assert_events_valid(validator: &jsonschema::Validator, events: &[GestureEvent]) {
    for event in events {
        event
            .validate()
            .unwrap_or_else(|e| panic!("invalid event {event:?}: {e}"));
        let doc = serde_json::to_value(event).expect("serializable");
        let errors: Vec<String> = validator.iter_errors(&doc).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "schema errors {errors:?} for {doc}");
    }
}

/// Every `start` has exactly one `end`, after it, with updates only in between; ids unique.
pub fn assert_paired(events: &[GestureEvent]) -> usize {
    let mut open: BTreeSet<u64> = BTreeSet::new();
    let mut closed: BTreeSet<u64> = BTreeSet::new();
    for e in events {
        match e.phase {
            GesturePhase::Start => {
                assert!(
                    !open.contains(&e.gesture_id) && !closed.contains(&e.gesture_id),
                    "id {} started twice",
                    e.gesture_id
                );
                open.insert(e.gesture_id);
            }
            GesturePhase::Update => assert!(open.contains(&e.gesture_id), "update outside {e:?}"),
            GesturePhase::End => {
                assert!(open.remove(&e.gesture_id), "end without start {e:?}");
                closed.insert(e.gesture_id);
            }
        }
    }
    open.len()
}

/// Begins and ends of continuous actions are paired (an id ends at most once, after begin).
pub fn assert_actions_paired(actions: &[Action]) -> usize {
    let mut open: BTreeSet<u64> = BTreeSet::new();
    let mut closed: BTreeSet<u64> = BTreeSet::new();
    for a in actions {
        let (Some(id), Some(phase)) = (a.id(), a.phase()) else {
            continue;
        };
        match phase {
            starkpel_gesture::ActionPhase::Begin => {
                assert!(!open.contains(&id) && !closed.contains(&id));
                open.insert(id);
            }
            starkpel_gesture::ActionPhase::Update => assert!(open.contains(&id)),
            starkpel_gesture::ActionPhase::End { .. } => {
                assert!(open.remove(&id), "end without begin {a:?}");
                closed.insert(id);
            }
        }
    }
    open.len()
}

/// Pose on the path from the open hand to `target` (`w` = 1 is the target). At `w` = 0.5 no
/// gesture enters; for pinch, fist and point no gesture holds either, but on the way to `flat`
/// the hand at 0.5 is already inside the hold condition of `flat_hand` (a loose flat hand).
pub fn toward(target: PoseKind, w: f32, hand: Handedness, at: Vec3) -> Hand {
    blend(PoseKind::Open, target, w, hand, at)
}

/// Pose on a path to `target` whose point `w` = 0.5 holds no gesture at all (so that forming
/// the target from there is a deliberate start): from the open hand, except for `flat`, which
/// is approached from the fist. `w` = 1 is the target, the same pose as `toward(target, 1)`.
pub fn approach(target: PoseKind, w: f32, hand: Handedness, at: Vec3) -> Hand {
    match target {
        PoseKind::Flat => blend(PoseKind::Fist, target, w, hand, at),
        _ => toward(target, w, hand, at),
    }
}

impl Session {
    /// Gradual change of one hand from `toward(target, w0)` to `toward(target, w1)` in `ticks`
    /// ticks, at `at`.
    pub fn morph(
        &mut self,
        target: PoseKind,
        hand: Handedness,
        at: Vec3,
        w0: f32,
        w1: f32,
        ticks: u32,
    ) -> StepOutput {
        let mut all = StepOutput::default();
        for k in 1..=ticks {
            let w = w0 + (w1 - w0) * k as f32 / ticks as f32;
            let out = self.step(vec![toward(target, w, hand, at)]);
            merge(&mut all, out);
        }
        all
    }

    /// Neutral pose (holding no gesture) until tracked, then the gesture formed and held for
    /// `hold` ticks.
    pub fn form(&mut self, target: PoseKind, hand: Handedness, at: Vec3, hold: u32) -> StepOutput {
        let mut all = self.hold(&[approach(target, 0.5, hand, at)], 60);
        for k in 1..=10 {
            let w = 0.5 + 0.5 * k as f32 / 10.0;
            merge(&mut all, self.step(vec![approach(target, w, hand, at)]));
        }
        merge(&mut all, self.hold(&[toward(target, 1.0, hand, at)], hold));
        all
    }

    /// Moves a held gesture of one hand from `from` to `to` in `ticks` ticks, then holds it
    /// there for `settle` ticks.
    pub fn drag(
        &mut self,
        target: PoseKind,
        hand: Handedness,
        from: Vec3,
        to: Vec3,
        ticks: u32,
        settle: u32,
    ) -> StepOutput {
        let mut all = StepOutput::default();
        for k in 1..=ticks {
            let at = from.lerp(to, k as f32 / ticks as f32);
            let out = self.step(vec![toward(target, 1.0, hand, at)]);
            merge(&mut all, out);
        }
        merge(
            &mut all,
            self.hold(&[toward(target, 1.0, hand, to)], settle),
        );
        all
    }
}

/// Continuous actions of `out` with their phase, filtered by a predicate on the action.
pub fn phases(
    out: &StepOutput,
    which: impl Fn(&Action) -> bool,
) -> Vec<starkpel_gesture::ActionPhase> {
    out.actions
        .iter()
        .filter(|a| which(a))
        .filter_map(Action::phase)
        .collect()
}
